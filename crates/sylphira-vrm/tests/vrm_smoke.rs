use std::path::Path;
use sylphira::{Avatar, AvatarState, LipSync};
use sylphira_vrm::{RigState, VrmAvatar, VrmFraming, VrmModel, VrmPlayer};

fn pack_glb(json_str: &str, bin: &[u8]) -> Vec<u8> {
    let mut json_bytes = json_str.as_bytes().to_vec();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while !bin_bytes.len().is_multiple_of(4) {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin_bytes);
    out
}

#[test]
fn cpu_and_gpu_render_synthetic_vrm() {
    let mut bin = Vec::new();
    // Triangle facing +Z
    for p in [[-0.4f32, 0.2, 0.0], [0.4, 0.2, 0.0], [0.0, 1.4, 0.0]] {
        for f in p {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let norm_off = bin.len();
    for _ in 0..3 {
        for f in [0.0f32, 0.0, 1.0] {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let json = format!(
        r#"{{
            "asset": {{"version": "2.0"}},
            "buffers": [{{"byteLength": {}}}],
            "bufferViews": [
                {{"buffer": 0, "byteOffset": 0, "byteLength": 36}},
                {{"buffer": 0, "byteOffset": {norm_off}, "byteLength": 36}}
            ],
            "accessors": [
                {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
                {{"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"}}
            ],
            "materials": [{{"pbrMetallicRoughness": {{"baseColorFactor": [0.2, 0.6, 0.9, 1.0]}}}}],
            "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "material": 0}}]}}],
            "nodes": [{{"mesh": 0}}],
            "scenes": [{{"nodes": [0]}}],
            "extensions": {{"VRMC_vrm": {{
                "specVersion": "1.0",
                "humanoid": {{"humanBones": {{"hips": {{"node": 0}}, "head": {{"node": 0}}}}}}
            }}}}
        }}"#,
        bin.len()
    );
    let glb = pack_glb(&json, &bin);
    let model = VrmModel::from_glb_bytes(&glb).unwrap();
    let mut avatar = VrmAvatar::open(model.clone(), 64, 64, VrmFraming::Full);
    assert!(avatar.set_state(AvatarState::Talking));
    assert!(avatar.set_lip_sync(LipSync::new(0.8, 0.2)));
    let frame = avatar.frame();
    assert!(
        frame.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
        "CPU rasterizer produced empty frame"
    );

    // GPU check if adapter available
    let instance = wgpu::Instance::default();
    if let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        && let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
    {
        let rig = RigState::new(&model);
        let mut gpu = sylphira_vrm::gpu::GpuVrmAvatar::new(model, &device, &queue, 64, 64).unwrap();
        let sub = gpu.render(&rig, VrmFraming::Full).unwrap();
        let _ = device.poll(wgpu::PollType::wait_for(sub));
    }
}

#[test]
#[ignore = "requires local VRM test models in Downloads"]
fn sanity_check_real_vrm_models() {
    for path_str in [
        r"C:\Users\User\Downloads\フロウVer3_通常版.vrm",
        r"C:\Users\User\Downloads\フロウVer3_PS版.vrm",
    ] {
        let path = Path::new(path_str);
        assert!(path.is_file(), "missing {}", path.display());
        let model = VrmModel::open(path).unwrap();
        assert!(!model.meshes.is_empty());
        assert!(!model.humanoid_bones.is_empty());
        let mut rig = RigState::new(&model);
        let mut player = VrmPlayer::from_model(&model);
        player.set_state(AvatarState::Talking);
        player.set_lip_sync(LipSync::new(0.85, 0.2));
        player.step(&model, &mut rig, 0.05);

        let mut frame = sylphira::Frame {
            width: 160,
            height: 240,
            pixels: vec![0; 160 * 240 * 4],
        };
        sylphira_vrm::raster::render_to_frame(&model, &rig, VrmFraming::Bust, &mut frame);
        let non_empty = frame
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        assert!(
            non_empty > 500,
            "{path_str} produced too few pixels: {non_empty}"
        );

        let instance = wgpu::Instance::default();
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let mut gpu =
            sylphira_vrm::gpu::GpuVrmAvatar::new(model, &device, &queue, 320, 480).unwrap();
        let sub = gpu.render(&rig, VrmFraming::Full).unwrap();
        device.poll(wgpu::PollType::wait_for(sub)).unwrap();
    }
}
