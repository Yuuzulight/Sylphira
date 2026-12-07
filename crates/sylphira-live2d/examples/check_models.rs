use std::path::Path;

use sylphira_live2d::Live2dModel;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let core = args
        .next()
        .ok_or("usage: check_models CORE MODEL.model3.json [MODEL.model3.json ...]")?;
    let models: Vec<_> = args.collect();
    if models.is_empty() {
        return Err("provide at least one MODEL.model3.json path".into());
    }

    for manifest in models {
        let manifest_path = Path::new(&manifest);
        // SAFETY: local diagnostic tool taking a trusted Core library and model path.
        let mut model = unsafe { Live2dModel::open(Path::new(&core), manifest_path)? };

        let part_count = model.part_ids().len();
        let drawable_count = model.drawable_ids().len();
        let param_count = model.parameter_ranges().len();
        let groups = model.groups().to_vec();
        let eye_blink = model.eye_blink_parameters().len();
        let lip_sync = model.lip_sync_parameters().len();
        let hit_areas = model.hit_areas().to_vec();

        let display_info = model.display_info()?;
        let user_data = model.user_data()?;
        let mut physics = model.physics()?;
        let mut pose_ctrl = model.pose_controller()?;

        let mut motion_count = 0usize;
        let mut pose = model.default_model_pose();
        for group in model.motion_groups() {
            let count = model.motion_count(group);
            let infos = model.motions_in_group(group);
            if infos.len() != count {
                return Err(format!("motion_count mismatch for group {group}").into());
            }
            for index in 0..count {
                let motion = model
                    .motion(group, index)?
                    .ok_or_else(|| format!("missing motion {group}[{index}]"))?;
                let mut sample = model.default_model_pose();
                motion.apply_model(&mut sample, 0.0, 1.0);
                motion.apply_model(&mut sample, motion.duration() * 0.5, 1.0);
                motion.apply_model(&mut sample, motion.duration(), 1.0);
                let _ = motion.events_between(0.0, motion.duration());
                motion_count += 1;
            }
        }

        let mut expression_count = 0usize;
        for name in model.expression_names() {
            let expression = model
                .expression(name)?
                .ok_or_else(|| format!("missing expression {name}"))?;
            let mut params = model.default_pose();
            expression.apply(&mut params, 1.0);
            expression_count += 1;
        }

        if let Some(rig) = &mut physics {
            rig.apply(&mut pose.parameters, 1.0 / 60.0);
        }
        if let Some(ctrl) = &mut pose_ctrl {
            ctrl.apply(&mut pose, 1.0 / 60.0);
        }
        pose.model_opacity = 0.75;
        model.apply_model_pose(&pose)?;
        let frame = model.render(256, 256)?;
        if frame.pixels.len() != 256 * 256 * 4 {
            return Err("unexpected rendered frame buffer size".into());
        }
        let hits_center = model.hit_test_frame(128.0, 128.0, 256, 256)?;
        let hits_upper = model.hit_test_frame(128.0, 64.0, 256, 256)?;
        if !hit_areas.is_empty() && hits_center.is_empty() && hits_upper.is_empty() {
            return Err(format!(
                "expected at least one hit area match on {}",
                manifest_path.display()
            )
            .into());
        }

        println!(
            "OK {}: params={}, parts={}, drawables={}, groups={} (eye={}, lip={}), hit_areas={} (center={:?}, upper={:?}), motions={}, expressions={}, cdi={}, userdata={}, physics={}, pose={}",
            manifest_path.display(),
            param_count,
            part_count,
            drawable_count,
            groups.len(),
            eye_blink,
            lip_sync,
            hit_areas.len(),
            hits_center,
            hits_upper,
            motion_count,
            expression_count,
            display_info.as_ref().map_or(0, |d| d.parameters.len()),
            user_data.as_ref().map_or(0, |u| u.entries.len()),
            physics.is_some(),
            pose_ctrl.is_some(),
        );
    }

    Ok(())
}
