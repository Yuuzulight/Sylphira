//! Linked part transitions from Cubism's pose3.json format.
//!
//! Feed the controller fresh authored part signals every frame. Its retained
//! weights are separate from those signals, so a fade never selects itself.

use std::path::Path;

use serde::Deserialize;

use crate::animation::{ModelPose, parse_json};
use crate::{Error, Result, read_bounded};

const DEFAULT_FADE_SECONDS: f32 = 0.5;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PoseFile {
    version: Option<u32>,
    #[serde(rename = "Type")]
    kind: String,
    fade_in_time: Option<f32>,
    groups: Vec<Vec<Node>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Node {
    id: String,
    #[serde(default)]
    link: Vec<String>,
    #[serde(skip)]
    opacity: f32,
}

struct Group {
    nodes: Vec<Node>,
    selected: Option<usize>,
}

pub struct PoseController {
    groups: Vec<Group>,
    fade_seconds: f32,
    transitioning: bool,
}

impl PoseController {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_limit(path, 2 * 1024 * 1024)
    }

    pub(crate) fn open_with_limit(path: &Path, limit: u64) -> Result<Self> {
        Self::parse(&read_bounded(path, limit)?)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file: PoseFile = parse_json(bytes)?;
        if file.version.unwrap_or(3) != 3 || file.kind != "Live2D Pose" {
            return Err(Error::Invalid("expected a version 3 Live2D pose"));
        }
        let fade_seconds = file.fade_in_time.unwrap_or(DEFAULT_FADE_SECONDS);
        if !fade_seconds.is_finite() || fade_seconds < 0.0 {
            return Err(Error::Invalid("pose fade must be finite and nonnegative"));
        }
        let groups = file
            .groups
            .into_iter()
            .filter(|nodes| !nodes.is_empty())
            .map(|nodes| Group {
                nodes,
                selected: None,
            })
            .collect();
        Ok(Self {
            groups,
            fade_seconds,
            transitioning: false,
        })
    }

    /// Resolves mutually exclusive parts, then mirrors their opacity to links.
    /// A frame with no active switch signal holds the last selected part.
    pub fn apply(&mut self, pose: &mut ModelPose, elapsed_seconds: f32) {
        self.transitioning = false;
        let delta = if self.fade_seconds == 0.0 {
            1.0
        } else if elapsed_seconds.is_finite() {
            (elapsed_seconds.max(0.0) / self.fade_seconds).min(1.0)
        } else {
            0.0
        };
        for group in &mut self.groups {
            let mut choice = group.selected;
            let mut strongest = 0.0;
            for (index, node) in group.nodes.iter().enumerate() {
                let Some(&signal) = pose.parts.get(&node.id) else {
                    continue;
                };
                if choice.is_none()
                    || signal > strongest
                    || (signal == strongest && group.selected == Some(index))
                {
                    choice = Some(index);
                    strongest = signal;
                }
            }
            let Some(selected) = choice else {
                continue;
            };
            if group.selected.is_none() {
                group.nodes[selected].opacity = 1.0;
            }
            group.selected = Some(selected);
            let visible = (group.nodes[selected].opacity + delta).min(1.0);
            let outgoing = outgoing_limit(visible);
            for (index, node) in group.nodes.iter_mut().enumerate() {
                node.opacity = if index == selected {
                    visible
                } else {
                    node.opacity.min(outgoing)
                };
                if let Some(opacity) = pose.parts.get_mut(&node.id) {
                    *opacity = node.opacity;
                }
            }
            self.transitioning |= visible < 1.0;
        }
        for group in &self.groups {
            for node in &group.nodes {
                if !pose.parts.contains_key(&node.id) {
                    continue;
                }
                for id in &node.link {
                    if let Some(opacity) = pose.parts.get_mut(id) {
                        *opacity = node.opacity;
                    }
                }
            }
        }
    }

    pub fn is_transitioning(&self) -> bool {
        self.transitioning
    }

    pub fn reset(&mut self) {
        self.transitioning = false;
        for group in &mut self.groups {
            group.selected = None;
            for node in &mut group.nodes {
                node.opacity = 0.0;
            }
        }
    }
}

fn outgoing_limit(incoming: f32) -> f32 {
    // At the midpoint keep enough of the outgoing part that the background
    // through overlapping art remains below Live2D's documented 15% limit.
    let gap_limit = if incoming < 1.0 {
        1.0 - 0.15 / (1.0 - incoming)
    } else {
        0.0
    };
    (1.0 - incoming).max(gap_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_group_and_fades_linked_parts() {
        let mut controller = PoseController::parse(
            br#"{
            "Type":"Live2D Pose","FadeInTime":0.5,
            "Groups":[[{"Id":"A"},{"Id":"B","Link":["B-shadow"]}]]
        }"#,
        )
        .unwrap();
        let pose_with = |a, b| ModelPose {
            parts: [("A".into(), a), ("B".into(), b), ("B-shadow".into(), 0.0)].into(),
            ..ModelPose::default()
        };
        let mut first = pose_with(1.0, 0.0);
        controller.apply(&mut first, 0.0);
        assert_eq!(first.parts["A"], 1.0);

        let mut switching = pose_with(0.0, 1.0);
        controller.apply(&mut switching, 0.25);
        assert!(controller.is_transitioning());
        assert_eq!(switching.parts["B"], 0.5);
        assert_eq!(switching.parts["B-shadow"], 0.5);
        assert!((switching.parts["A"] - 0.7).abs() < 1e-6);

        let mut settled = pose_with(0.0, 0.0);
        controller.apply(&mut settled, 0.25);
        assert!(!controller.is_transitioning());
        assert_eq!(settled.parts["A"], 0.0);
        assert_eq!(settled.parts["B"], 1.0);
        assert_eq!(settled.parts["B-shadow"], 1.0);
    }
}
