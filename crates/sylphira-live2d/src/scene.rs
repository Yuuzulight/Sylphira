use crate::{Error, Result};

pub(crate) const DOUBLE_SIDED_FLAG: u8 = 1 << 2;
pub(crate) const INVERTED_MASK_FLAG: u8 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Point {
    pub x: f32,
    pub y: f32,
}

/// Cubism color blend modes matching `csmColorBlendType_*` in `Live2DCubismCore.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum ColorBlendMode {
    Normal = 0,
    AddCompatible = 1,
    MultiplyCompatible = 2,
    Add = 3,
    AddGlow = 4,
    Darken = 5,
    Multiply = 6,
    ColorBurn = 7,
    LinearBurn = 8,
    Lighten = 9,
    Screen = 10,
    ColorDodge = 11,
    Overlay = 12,
    SoftLight = 13,
    HardLight = 14,
    LinearLight = 15,
    Hue = 16,
    Color = 17,
}

impl ColorBlendMode {
    #[cfg(test)]
    pub const ALL: [Self; 18] = [
        Self::Normal,
        Self::AddCompatible,
        Self::MultiplyCompatible,
        Self::Add,
        Self::AddGlow,
        Self::Darken,
        Self::Multiply,
        Self::ColorBurn,
        Self::LinearBurn,
        Self::Lighten,
        Self::Screen,
        Self::ColorDodge,
        Self::Overlay,
        Self::SoftLight,
        Self::HardLight,
        Self::LinearLight,
        Self::Hue,
        Self::Color,
    ];

    #[cfg(feature = "gpu")]
    pub fn is_classic(self) -> bool {
        matches!(
            self,
            Self::Normal | Self::AddCompatible | Self::MultiplyCompatible
        )
    }

    #[cfg(any(feature = "gpu", test))]
    pub fn as_u32(self) -> u32 {
        self as u32
    }
}

impl TryFrom<i32> for ColorBlendMode {
    type Error = Error;

    fn try_from(value: i32) -> Result<Self> {
        match value {
            0 => Ok(Self::Normal),
            1 => Ok(Self::AddCompatible),
            2 => Ok(Self::MultiplyCompatible),
            3 => Ok(Self::Add),
            4 => Ok(Self::AddGlow),
            5 => Ok(Self::Darken),
            6 => Ok(Self::Multiply),
            7 => Ok(Self::ColorBurn),
            8 => Ok(Self::LinearBurn),
            9 => Ok(Self::Lighten),
            10 => Ok(Self::Screen),
            11 => Ok(Self::ColorDodge),
            12 => Ok(Self::Overlay),
            13 => Ok(Self::SoftLight),
            14 => Ok(Self::HardLight),
            15 => Ok(Self::LinearLight),
            16 => Ok(Self::Hue),
            17 => Ok(Self::Color),
            _ => Err(Error::Invalid("unsupported Cubism color blend mode")),
        }
    }
}

pub(crate) struct Mesh<'a> {
    pub order: i32,
    pub flags: u8,
    pub visible: bool,
    pub texture: usize,
    pub opacity: f32,
    pub positions: &'a [Point],
    pub uvs: &'a [Point],
    pub indices: &'a [u16],
    pub masks: &'a [i32],
    pub multiply: [f32; 4],
    pub screen: [f32; 4],
    pub blend: ColorBlendMode,
    pub parent_part: Option<usize>,
}

impl Mesh<'_> {
    pub fn is_double_sided(&self) -> bool {
        self.flags & DOUBLE_SIDED_FLAG != 0
    }
}

pub(crate) struct Offscreen<'a> {
    pub blend: ColorBlendMode,
    pub opacity: f32,
    pub owner_part: usize,
    pub multiply: [f32; 4],
    pub screen: [f32; 4],
    pub masks: &'a [i32],
    pub flags: u8,
}

pub(crate) struct Scene<'a> {
    pub meshes: Vec<Mesh<'a>>,
    pub offscreens: Vec<Offscreen<'a>>,
    pub part_parents: Vec<Option<usize>>,
    pub part_offscreens: Vec<Option<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderItem {
    Drawable(usize),
    Offscreen(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RenderPlan {
    pub root: Vec<RenderItem>,
    pub offscreens: Vec<Vec<RenderItem>>,
    pub max_depth: usize,
}

impl Scene<'_> {
    pub fn render_plan(&self) -> Result<RenderPlan> {
        if self.offscreens.is_empty() {
            let mut items: Vec<(i32, usize)> = self
                .meshes
                .iter()
                .enumerate()
                .filter(|(_, mesh)| mesh.visible && mesh.opacity > 0.0 && !mesh.indices.is_empty())
                .map(|(index, mesh)| (mesh.order, index))
                .collect();
            items.sort_unstable();
            return Ok(RenderPlan {
                root: items
                    .into_iter()
                    .map(|(_, index)| RenderItem::Drawable(index))
                    .collect(),
                offscreens: Vec::new(),
                max_depth: 0,
            });
        }

        let part_count = self.part_parents.len();
        let offscreen_count = self.offscreens.len();
        if self.part_offscreens.len() != part_count {
            return Err(Error::Invalid("mismatched Cubism part offscreen table"));
        }
        for &offscreen in &self.part_offscreens {
            if offscreen.is_some_and(|index| index >= offscreen_count) {
                return Err(Error::Invalid("invalid Cubism part offscreen index"));
            }
        }
        for offscreen in &self.offscreens {
            if offscreen.owner_part >= part_count {
                return Err(Error::Invalid("invalid Cubism offscreen owner index"));
            }
        }
        for mesh in &self.meshes {
            if mesh.parent_part.is_some_and(|index| index >= part_count) {
                return Err(Error::Invalid("invalid Cubism drawable parent part index"));
            }
        }

        // Resolve the nearest enclosing offscreen for each part (including itself).
        let part_enclosing = resolve_part_enclosing(&self.part_parents, &self.part_offscreens)?;

        // Resolve parent offscreen for each offscreen via its owner part's parent.
        let mut offscreen_parent = vec![None; offscreen_count];
        for (index, offscreen) in self.offscreens.iter().enumerate() {
            offscreen_parent[index] = self.part_parents[offscreen.owner_part]
                .and_then(|parent_part| part_enclosing[parent_part]);
        }

        // Compute depth and visibility propagation across offscreens.
        let mut depth = vec![0usize; offscreen_count];
        let mut active = vec![false; offscreen_count];
        for index in 0..offscreen_count {
            let mut current_depth = 1usize;
            let mut is_active = self.offscreens[index].opacity > 0.0;
            let mut cursor = offscreen_parent[index];
            while let Some(parent) = cursor {
                current_depth += 1;
                if current_depth > offscreen_count {
                    return Err(Error::Invalid("cyclic Cubism offscreen hierarchy"));
                }
                if self.offscreens[parent].opacity <= 0.0 {
                    is_active = false;
                }
                cursor = offscreen_parent[parent];
            }
            depth[index] = current_depth;
            active[index] = is_active;
        }

        type SortKey = (i32, usize);
        let mut root_items: Vec<(SortKey, RenderItem)> = Vec::new();
        let mut offscreen_items: Vec<Vec<(SortKey, RenderItem)>> =
            vec![Vec::new(); offscreen_count];

        for (index, mesh) in self.meshes.iter().enumerate() {
            if !mesh.visible || mesh.opacity <= 0.0 || mesh.indices.is_empty() {
                continue;
            }
            let target = mesh.parent_part.and_then(|part| part_enclosing[part]);
            let entry = ((mesh.order, index), RenderItem::Drawable(index));
            match target {
                None => root_items.push(entry),
                Some(offscreen) if active[offscreen] => offscreen_items[offscreen].push(entry),
                Some(_) => {}
            }
        }

        let mut order: Vec<usize> = (0..offscreen_count).collect();
        order.sort_unstable_by(|&a, &b| depth[b].cmp(&depth[a]).then(a.cmp(&b)));

        let mut max_depth = 0usize;
        let mut sorted_offscreens = vec![Vec::new(); offscreen_count];
        for index in order {
            if !active[index] || offscreen_items[index].is_empty() {
                continue;
            }
            let mut items = std::mem::take(&mut offscreen_items[index]);
            items.sort_unstable_by_key(|&(key, _)| key);
            let min_key = items[0].0;
            sorted_offscreens[index] = items.into_iter().map(|(_, item)| item).collect();
            max_depth = max_depth.max(depth[index]);
            let entry = (min_key, RenderItem::Offscreen(index));
            match offscreen_parent[index] {
                None => root_items.push(entry),
                Some(parent) => offscreen_items[parent].push(entry),
            }
        }

        root_items.sort_unstable_by_key(|&(key, _)| key);
        let root = root_items.into_iter().map(|(_, item)| item).collect();
        Ok(RenderPlan {
            root,
            offscreens: sorted_offscreens,
            max_depth,
        })
    }
}

pub(crate) fn resolve_part_enclosing(
    part_parents: &[Option<usize>],
    part_offscreens: &[Option<usize>],
) -> Result<Vec<Option<usize>>> {
    let part_count = part_parents.len();
    if part_offscreens.len() != part_count {
        return Err(Error::Invalid("mismatched Cubism part offscreen table"));
    }
    for &parent in part_parents {
        if parent.is_some_and(|index| index >= part_count) {
            return Err(Error::Invalid("invalid Cubism parent part index"));
        }
    }
    let mut part_enclosing = vec![None; part_count];
    for (start, slot) in part_enclosing.iter_mut().enumerate() {
        let mut cursor = Some(start);
        for _ in 0..=part_count {
            let Some(part) = cursor else {
                break;
            };
            if let Some(offscreen) = part_offscreens[part] {
                *slot = Some(offscreen);
                break;
            }
            cursor = part_parents[part];
        }
        let mut verify = cursor;
        let mut steps = 0;
        while let Some(part) = verify {
            steps += 1;
            if steps > part_count {
                return Err(Error::Invalid("cyclic Cubism part hierarchy"));
            }
            verify = part_parents[part];
        }
    }
    Ok(part_enclosing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_mesh(order: i32, visible: bool, parent_part: Option<usize>) -> Mesh<'static> {
        static POS: [Point; 3] = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 0.0, y: 1.0 },
        ];
        static IDX: [u16; 3] = [0, 1, 2];
        Mesh {
            order,
            flags: 0,
            visible,
            texture: 0,
            opacity: 1.0,
            positions: &POS,
            uvs: &POS,
            indices: &IDX,
            masks: &[],
            multiply: [1.0; 4],
            screen: [0.0; 4],
            blend: ColorBlendMode::Normal,
            parent_part,
        }
    }

    fn dummy_offscreen(owner_part: usize, opacity: f32) -> Offscreen<'static> {
        Offscreen {
            blend: ColorBlendMode::Normal,
            opacity,
            owner_part,
            multiply: [1.0; 4],
            screen: [0.0; 4],
            masks: &[],
            flags: 0,
        }
    }

    #[test]
    fn color_blend_mode_maps_all_cubism_values() {
        for (raw, mode) in ColorBlendMode::ALL.iter().enumerate() {
            assert_eq!(ColorBlendMode::try_from(raw as i32).unwrap(), *mode);
            assert_eq!(mode.as_u32(), raw as u32);
        }
        assert!(ColorBlendMode::try_from(-1).is_err());
        assert!(ColorBlendMode::try_from(18).is_err());
    }

    #[test]
    fn render_plan_nests_offscreens_and_prunes_invisible_groups() {
        // Parts: 0 (root), 1 (parent=0, offscreen 0), 2 (parent=1), 3 (parent=1, offscreen 1), 4 (parent=0, offscreen 2, opacity 0)
        let scene = Scene {
            meshes: vec![
                dummy_mesh(5, true, Some(0)),   // 0: root before offscreens
                dummy_mesh(20, true, Some(2)),  // 1: inside offscreen 0 via part 2 -> part 1
                dummy_mesh(15, true, Some(3)),  // 2: inside nested offscreen 1 (earlier order!)
                dummy_mesh(25, false, Some(2)), // 3: invisible
                dummy_mesh(30, true, Some(4)),  // 4: inside zero-opacity offscreen 2
                dummy_mesh(40, true, None),     // 5: root after offscreens
            ],
            offscreens: vec![
                dummy_offscreen(1, 1.0), // 0: owner part 1
                dummy_offscreen(3, 1.0), // 1: owner part 3 (nested inside 0)
                dummy_offscreen(4, 0.0), // 2: owner part 4 (invisible)
            ],
            part_parents: vec![None, Some(0), Some(1), Some(1), Some(0)],
            part_offscreens: vec![None, Some(0), None, Some(1), Some(2)],
        };

        let plan = scene.render_plan().unwrap();
        assert_eq!(plan.max_depth, 2);
        assert_eq!(
            plan.root,
            vec![
                RenderItem::Drawable(0),
                RenderItem::Offscreen(0),
                RenderItem::Drawable(5),
            ]
        );
        assert_eq!(
            plan.offscreens[0],
            vec![RenderItem::Offscreen(1), RenderItem::Drawable(1)]
        );
        assert_eq!(plan.offscreens[1], vec![RenderItem::Drawable(2)]);
        assert!(plan.offscreens[2].is_empty());
    }

    #[test]
    fn render_plan_rejects_cyclic_part_hierarchy() {
        let scene = Scene {
            meshes: vec![dummy_mesh(0, true, Some(0))],
            offscreens: vec![dummy_offscreen(0, 1.0)],
            part_parents: vec![Some(1), Some(0)],
            part_offscreens: vec![Some(0), None],
        };
        assert!(scene.render_plan().is_err());
    }
}
