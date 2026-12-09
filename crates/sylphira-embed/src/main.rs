mod model;
mod wire;

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};
use sylphira::{AvatarState, LipSync};

use model::{OutputSize, RenderModel};
use wire::{Request, Response};

const STEP_INTERVAL: Duration = Duration::from_millis(33);
const MAX_ELAPSED: Duration = Duration::from_millis(250);
const MAX_DIMENSION: u32 = 640;

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    serve(&mut input, &mut output)
}

struct Session {
    model: RenderModel,
    last_step: Instant,
    state: AvatarState,
    lip: LipSync,
    pending: bool,
}

impl Session {
    fn new(model: RenderModel) -> Self {
        Self {
            model,
            last_step: Instant::now(),
            state: AvatarState::Idle,
            lip: LipSync::default(),
            pending: false,
        }
    }

    fn update(
        &mut self,
        state: Option<&str>,
        open: Option<f32>,
        form: Option<f32>,
        now: Instant,
    ) -> Result<bool, &'static str> {
        if let Some(state) = state {
            let parsed = AvatarState::from_name(state).ok_or("invalid_state")?;
            self.pending |= self.state != parsed;
            self.state = parsed;
        }
        let lip = LipSync::new(open.unwrap_or(self.lip.open), form.unwrap_or(self.lip.form));
        self.pending |= self.lip != lip;
        self.lip = lip;

        let elapsed = now.saturating_duration_since(self.last_step);
        if elapsed < STEP_INTERVAL || (!self.pending && self.model.next_frame_due().is_none()) {
            return Ok(false);
        }
        self.last_step = now;
        self.pending = false;
        let mut changed = self.model.set_state(self.state);
        changed |= self.model.set_lip_sync(self.lip);
        changed |= self.model.advance(elapsed.min(MAX_ELAPSED));
        Ok(changed)
    }

    fn next_delay(&self, now: Instant) -> Option<u64> {
        let elapsed = now.saturating_duration_since(self.last_step);
        let cooldown = STEP_INTERVAL.saturating_sub(elapsed);
        let model_delay = self
            .model
            .next_frame_due()
            .map(|due| due.saturating_sub(elapsed));
        let delay = if self.pending {
            cooldown
        } else {
            model_delay?.max(cooldown)
        };
        let rounded_millis = delay.as_nanos().div_ceil(1_000_000);
        Some(rounded_millis.clamp(1, u128::from(u64::MAX)) as u64)
    }

    fn reply(&mut self, output: &mut impl Write, changed: bool) -> io::Result<()> {
        let next = self.next_delay(Instant::now());
        if changed {
            let Some(frame) = self.model.prepare_frame() else {
                return wire::send(output, &Response::error("invalid_renderer_frame"), &[]);
            };
            let response = Response::frame(frame, next);
            wire::send(output, &response, &frame.pixels)
        } else {
            wire::send(output, &Response::success(next), &[])
        }
    }
}

fn serve(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    let mut greeted = false;
    let mut session: Option<Session> = None;

    while let Some(packet) = wire::receive(input)? {
        let request = match serde_json::from_slice::<Request>(&packet) {
            Ok(request) => request,
            Err(_) => {
                wire::send(output, &Response::error("invalid_request"), &[])?;
                continue;
            }
        };
        match request {
            Request::Hello { version } if version == wire::VERSION && !greeted => {
                greeted = true;
                wire::send(output, &Response::hello(), &[])?;
            }
            Request::Hello { .. } if !greeted => {
                wire::send(output, &Response::error("unsupported_version"), &[])?;
            }
            _ if !greeted => wire::send(output, &Response::error("hello_required"), &[])?,
            Request::Hello { .. } => {
                wire::send(output, &Response::error("already_greeted"), &[])?;
            }
            Request::Open {
                version,
                format,
                model_path,
                cubism_core_path,
                width,
                height,
                framing,
                extreme_limits,
            } => {
                if version != wire::VERSION {
                    wire::send(output, &Response::error("unsupported_version"), &[])?;
                    continue;
                }
                if session.is_some() {
                    wire::send(output, &Response::error("already_open"), &[])?;
                    continue;
                }
                let result = OutputSize::new(width, height).and_then(|size| {
                    RenderModel::open(
                        format,
                        &model_path,
                        cubism_core_path.as_deref(),
                        size,
                        framing,
                        extreme_limits,
                    )
                });
                match result {
                    Ok(model) => {
                        let mut active = Session::new(model);
                        active.reply(output, true)?;
                        session = Some(active);
                    }
                    Err(error) => wire::send(output, &Response::error(error), &[])?,
                }
            }
            Request::Update { state, open, form } => {
                if let Some(session) = &mut session {
                    match session.update(state.as_deref(), open, form, Instant::now()) {
                        Ok(changed) => session.reply(output, changed)?,
                        Err(error) => wire::send(output, &Response::error(error), &[])?,
                    }
                } else {
                    wire::send(output, &Response::error("not_open"), &[])?;
                }
            }
            Request::Close => {
                wire::send(output, &Response::success(None), &[])?;
                return Ok(());
            }
        }
    }

    Ok(())
}
