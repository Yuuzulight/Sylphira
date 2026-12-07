use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sylphira_live2d::{
    Live2dModel,
    animation::{Expression, ModelPose, Motion},
    gpu::GpuAvatar,
    physics::Physics,
    pose::PoseController,
};
use wgpu::util::TextureBlitter;
use wgpu::*;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

type AppResult<T> = Result<T, Box<dyn std::error::Error>>;
const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

fn main() -> AppResult<()> {
    let mut args = std::env::args_os().skip(1);
    let core = args.next().ok_or(usage())?;
    let model = args.next().ok_or(usage())?;
    let mut motion = None;
    let mut expression = None;
    let mut expression_name = None;
    let mut trigger_group = None;
    let mut frame_limit = None;
    let mut use_physics = true;
    while let Some(flag) = args.next() {
        if flag == "--no-physics" {
            use_physics = false;
            continue;
        }
        let value = args.next().ok_or(usage())?;
        match flag.to_str() {
            Some("--motion") if motion.is_none() => motion = Some(Motion::open(Path::new(&value))?),
            Some("--expression") if expression.is_none() => {
                expression = Some(Expression::open(Path::new(&value))?)
            }
            Some("--trigger-motion") if trigger_group.is_none() => {
                trigger_group = Some(value.into_string().map_err(|_| usage())?);
            }
            Some("--model-expression") if expression_name.is_none() => {
                expression_name = Some(value.into_string().map_err(|_| usage())?);
            }
            Some("--frames") if frame_limit.is_none() => frame_limit = Some(frame_count(value)?),
            _ => return Err(usage().into()),
        }
    }
    if expression.is_some() && expression_name.is_some() {
        return Err("choose one expression file or model expression name".into());
    }
    // SAFETY: the operator passes a trusted local Cubism library and model.
    let loaded = unsafe { Live2dModel::open(Path::new(&core), Path::new(&model))? };
    if motion.is_none() {
        motion = loaded.idle_motion()?;
    }
    if let Some(name) = expression_name {
        expression = Some(
            loaded
                .expression(&name)?
                .ok_or("model expression name was absent")?,
        );
    }
    let trigger_motion = match trigger_group {
        Some(group) => Some(
            loaded
                .motion(&group, 0)?
                .ok_or("trigger motion group was absent")?,
        ),
        None => None,
    };

    let mut app = App {
        model: Some(loaded),
        motion,
        trigger_motion,
        expression,
        state: None,
        failed: None,
        frame_limit,
        use_physics,
        rendered: 0,
    };
    let events = EventLoop::new()?;
    events.run_app(&mut app)?;
    if let Some(error) = app.failed {
        return Err(error);
    }
    if let Some(limit) = app.frame_limit {
        println!("Presented {} GPU frames", app.rendered);
        if app.rendered < limit {
            return Err("viewer closed before reaching the frame count".into());
        }
    }
    Ok(())
}

fn usage() -> &'static str {
    "usage: viewer CORE MODEL.model3.json [--motion FILE] [--trigger-motion GROUP] [--expression FILE | --model-expression NAME] [--no-physics] [--frames COUNT]"
}

fn frame_count(value: OsString) -> AppResult<u64> {
    let frames: u64 = value.to_str().ok_or(usage())?.parse()?;
    if frames == 0 {
        return Err("frame count must be positive".into());
    }
    Ok(frames)
}

struct App {
    model: Option<Live2dModel>,
    motion: Option<Motion>,
    trigger_motion: Option<Motion>,
    expression: Option<Expression>,
    state: Option<State>,
    failed: Option<Box<dyn std::error::Error>>,
    frame_limit: Option<u64>,
    use_physics: bool,
    rendered: u64,
}

struct State {
    window: Arc<Window>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Device,
    queue: Queue,
    avatar: GpuAvatar,
    blitter: TextureBlitter,
    defaults: ModelPose,
    pose: ModelPose,
    pose_controller: Option<PoseController>,
    physics: Option<Physics>,
    previous_pose: Instant,
    trigger_started: Option<Instant>,
    start: Instant,
    paused_at: Option<Instant>,
    motion_ended: bool,
    expression: ExpressionState,
    next_frame: Instant,
    drawable: bool,
    occluded: bool,
}

impl State {
    async fn open(window: Arc<Window>, model: Live2dModel, use_physics: bool) -> AppResult<Self> {
        let instance = Instance::new(&InstanceDescriptor::from_env_or_default());
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?;
        let info = adapter.get_info();
        println!("{} ({:?})", info.name, info.backend);
        let (device, queue) = adapter.request_device(&DeviceDescriptor::default()).await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("adapter cannot present to the viewer")?;
        let caps = surface.get_capabilities(&adapter);
        if caps.formats.contains(&gpu_format()) {
            config.format = gpu_format();
        }
        if caps.alpha_modes.contains(&CompositeAlphaMode::Opaque) {
            config.alpha_mode = CompositeAlphaMode::Opaque;
        }
        config.present_mode = PresentMode::Fifo;
        let defaults = model.default_model_pose();
        let pose_controller = model.pose_controller()?;
        let physics = if use_physics { model.physics()? } else { None };
        let avatar = GpuAvatar::new(model, &device, &queue, config.width, config.height)?;
        surface.configure(&device, &config);
        let blitter = TextureBlitter::new(&device, config.format);
        let now = Instant::now();
        Ok(Self {
            window,
            surface,
            config,
            device,
            queue,
            avatar,
            blitter,
            pose: defaults.clone(),
            defaults,
            pose_controller,
            physics,
            previous_pose: now,
            trigger_started: None,
            start: now,
            paused_at: None,
            motion_ended: false,
            expression: ExpressionState::default(),
            next_frame: now,
            drawable: true,
            occluded: false,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> AppResult<()> {
        self.drawable = size.width != 0 && size.height != 0;
        if self.drawable {
            self.avatar.resize(size.width, size.height)?;
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.window.request_redraw();
        }
        Ok(())
    }

    fn redraw(
        &mut self,
        motion: Option<&Motion>,
        trigger_motion: Option<&Motion>,
        expression: Option<&Expression>,
    ) -> AppResult<bool> {
        if !self.drawable || self.occluded {
            return Ok(false);
        }
        let now = Instant::now();
        self.next_frame = now + FRAME_INTERVAL;
        self.pose.clone_from(&self.defaults);
        if let Some(motion) = motion {
            let elapsed = (self.paused_at.unwrap_or(now) - self.start).as_secs_f32();
            motion.apply_model(&mut self.pose, elapsed, 1.0);
            self.motion_ended = !motion.is_looping() && elapsed > motion.duration();
        }
        if let Some((started, trigger)) = self.trigger_started.zip(trigger_motion) {
            let elapsed = (now - started).as_secs_f32();
            if elapsed <= trigger.duration() {
                trigger.apply_model(&mut self.pose, elapsed, 1.0);
            } else {
                self.trigger_started = None;
            }
        }
        if let Some(expression) = expression {
            let weight = self.expression.advance(expression, now);
            expression.apply(&mut self.pose.parameters, weight);
        }
        let delta = (now - self.previous_pose).as_secs_f32();
        if let Some(physics) = &mut self.physics {
            physics.apply(&mut self.pose.parameters, delta);
        }
        if let Some(controller) = &mut self.pose_controller {
            controller.apply(&mut self.pose, delta);
        }
        self.previous_pose = now;
        self.avatar.apply_model_pose(&self.pose)?;
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(SurfaceError::Outdated | SurfaceError::Lost) => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return Ok(false);
            }
            Err(SurfaceError::Timeout) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        self.avatar.render()?;
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("Sylphira viewer presentation"),
            });
        self.blitter.copy(
            &self.device,
            &mut encoder,
            self.avatar.texture_view(),
            &view,
        );
        self.queue.submit([encoder.finish()]);
        self.window.pre_present_notify();
        frame.present();
        Ok(true)
    }

    fn animate(&self, motion: Option<&Motion>) -> bool {
        motion.is_some() && !self.motion_ended && self.paused_at.is_none()
            || self.expression.transition.is_some()
            || self.trigger_started.is_some()
            || self.physics.is_some() && self.paused_at.is_none()
            || self
                .pose_controller
                .as_ref()
                .is_some_and(PoseController::is_transitioning)
    }
}

#[derive(Default)]
struct ExpressionState {
    weight: f32,
    enabled: bool,
    transition: Option<(Instant, f32)>,
}

impl ExpressionState {
    fn toggle(&mut self, expression: &Expression, now: Instant) {
        let weight = self.advance(expression, now);
        self.enabled = !self.enabled;
        self.transition = Some((now, weight));
    }

    fn advance(&mut self, expression: &Expression, now: Instant) -> f32 {
        if let Some((start, initial)) = self.transition {
            let elapsed = (now - start).as_secs_f32();
            let alpha = if self.enabled {
                expression.fade_in_weight(elapsed)
            } else {
                1.0 - expression.fade_out_weight(elapsed)
            };
            let target = f32::from(self.enabled);
            self.weight = initial + (target - initial) * alpha;
            if alpha >= 1.0 {
                self.transition = None;
            }
        }
        self.weight
    }
}

fn gpu_format() -> TextureFormat {
    sylphira_live2d::gpu::OUTPUT_FORMAT
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let opened = (|| -> AppResult<State> {
            let window = events.create_window(
                Window::default_attributes()
                    .with_title("Sylphira Live2D Preview")
                    .with_inner_size(LogicalSize::new(800, 800)),
            )?;
            let model = self.model.take().ok_or("viewer model already loaded")?;
            pollster::block_on(State::open(Arc::new(window), model, self.use_physics))
        })();
        match opened {
            Ok(state) => {
                state.window.request_redraw();
                self.state = Some(state);
            }
            Err(error) => {
                self.failed = Some(error);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut().filter(|state| state.window.id() == id) else {
            return;
        };
        let result = match event {
            WindowEvent::CloseRequested => {
                events.exit();
                Ok(())
            }
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::Occluded(occluded) => {
                state.occluded = occluded;
                if !occluded {
                    state.window.request_redraw();
                }
                Ok(())
            }
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == ElementState::Pressed && !key.repeat =>
            {
                let now = Instant::now();
                match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => events.exit(),
                    Key::Named(NamedKey::Space) if self.motion.is_some() => {
                        if let Some(paused) = state.paused_at.take() {
                            state.start += now - paused;
                        } else {
                            state.paused_at = Some(now);
                        }
                        state.window.request_redraw();
                    }
                    Key::Character("r" | "R") => {
                        state.start = now;
                        state.motion_ended = false;
                        state.trigger_started = None;
                        state.previous_pose = now;
                        if let Some(physics) = &mut state.physics {
                            physics.reset();
                        }
                        if let Some(pose) = &mut state.pose_controller {
                            pose.reset();
                        }
                        state.paused_at = None;
                        state.window.request_redraw();
                    }
                    Key::Named(NamedKey::Enter) if self.trigger_motion.is_some() => {
                        state.trigger_started = Some(now);
                        state.previous_pose = now;
                        state.window.request_redraw();
                    }
                    Key::Character("e" | "E") => {
                        if let Some(expression) = &self.expression {
                            state.expression.toggle(expression, now);
                            state.window.request_redraw();
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
            WindowEvent::RedrawRequested => state
                .redraw(
                    self.motion.as_ref(),
                    self.trigger_motion.as_ref(),
                    self.expression.as_ref(),
                )
                .map(|presented| {
                    if presented {
                        self.rendered += 1;
                        if self.frame_limit.is_some_and(|limit| self.rendered >= limit) {
                            events.exit();
                        }
                    }
                }),
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.failed = Some(error);
            events.exit();
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(state) = &mut self.state
            && state.drawable
            && !state.occluded
            && (self.frame_limit.is_some() || state.animate(self.motion.as_ref()))
        {
            if now >= state.next_frame {
                state.window.request_redraw();
            }
            events.set_control_flow(ControlFlow::WaitUntil(
                state.next_frame.max(now + Duration::from_millis(1)),
            ));
        } else {
            events.set_control_flow(ControlFlow::Wait);
        }
    }
}
