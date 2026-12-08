use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::slice;

use crate::scene::{ColorBlendMode, Mesh, Offscreen, Point, Scene, resolve_part_enclosing};
use crate::{
    Error, Result,
    animation::{ModelPose, ParameterPose},
};

type ModelPtr = *mut c_void;
type Getter<T> = unsafe extern "C" fn(ModelPtr) -> *const T;
type Count = unsafe extern "C" fn(ModelPtr) -> i32;
type ValueArray = unsafe extern "C" fn(ModelPtr) -> *mut f32;

struct OffscreenCore {
    count: Count,
    blend_modes: Getter<i32>,
    opacities: Getter<f32>,
    owners: Getter<i32>,
    multiply: Getter<[f32; 4]>,
    screen: Getter<[f32; 4]>,
    mask_counts: Getter<i32>,
    masks: Getter<*const i32>,
    constant_flags: Getter<u8>,
    part_parents: Getter<i32>,
    part_offscreens: Getter<i32>,
    drawable_parents: Getter<i32>,
}

struct Core {
    update: unsafe extern "C" fn(ModelPtr),
    canvas: unsafe extern "C" fn(ModelPtr, *mut Point, *mut Point, *mut f32),
    count: Count,
    render_orders: Getter<i32>,
    constant_flags: Getter<u8>,
    dynamic_flags: Getter<u8>,
    textures: Getter<i32>,
    opacity: Getter<f32>,
    vertex_counts: Getter<i32>,
    positions: Getter<*const Point>,
    uvs: Getter<*const Point>,
    index_counts: Getter<i32>,
    indices: Getter<*const u16>,
    mask_counts: Getter<i32>,
    masks: Getter<*const i32>,
    multiply: Getter<[f32; 4]>,
    screen: Getter<[f32; 4]>,
    parameter_values: ValueArray,
    part_opacities: ValueArray,
    drawable_blend_modes: Option<Getter<i32>>,
    offscreen: Option<OffscreenCore>,
    _library: libloading::Library,
}

struct Aligned {
    ptr: NonNull<u8>,
    layout: Layout,
}

impl Aligned {
    fn new(size: usize, align: usize) -> Result<Self> {
        let layout = Layout::from_size_align(size, align)
            .map_err(|_| Error::Invalid("invalid Core buffer layout"))?;
        // SAFETY: callers supply nonzero sizes. The allocation is owned here.
        let ptr = NonNull::new(unsafe { alloc_zeroed(layout) })
            .ok_or(Error::Invalid("Core buffer allocation failed"))?;
        Ok(Self { ptr, layout })
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        // SAFETY: this is the original allocation and layout.
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) }
    }
}

pub(crate) struct Model {
    ptr: NonNull<c_void>,
    _model_buffer: Aligned,
    _moc_buffer: Aligned,
    core: Core,
    parameters: HashMap<String, Parameter>,
    parts: HashMap<String, Parameter>,
    part_ids: Vec<String>,
    drawable_ids: Vec<String>,
    model_opacity: f32,
}

struct Parameter {
    index: usize,
    min: f32,
    max: f32,
    default: f32,
    repeat: bool,
}

pub(crate) struct Canvas {
    pub size: Point,
    pub origin: Point,
    pub pixels_per_unit: f32,
}

impl Model {
    pub unsafe fn open(path: &Path, bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 64 || !bytes.starts_with(b"MOC3") {
            return Err(Error::Invalid("missing MOC3 header"));
        }
        // SAFETY: the caller trusts this native library and model. Symbol types
        // follow the published Cubism Native Core API.
        unsafe {
            let path = path.canonicalize()?;
            #[cfg(windows)]
            let library: libloading::Library = {
                use libloading::os::windows::{
                    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
                };
                Library::load_with_flags(
                    path,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )?
                .into()
            };
            #[cfg(not(windows))]
            let library = libloading::Library::new(path)?;
            macro_rules! symbol {
                ($name:literal) => {
                    *library.get(concat!($name, "\0").as_bytes())?
                };
            }
            macro_rules! opt_symbol {
                ($name:literal) => {
                    library
                        .get(concat!($name, "\0").as_bytes())
                        .ok()
                        .map(|symbol| *symbol)
                };
            }
            let version: unsafe extern "C" fn() -> u32 = symbol!("csmGetVersion");
            if version() < 0x0402_0003 {
                return Err(Error::Invalid("Cubism Core 4.2.03 or newer is required"));
            }
            let moc_version: unsafe extern "C" fn(*const c_void, u32) -> u32 =
                symbol!("csmGetMocVersion");
            let latest: unsafe extern "C" fn() -> u32 = symbol!("csmGetLatestMocVersion");
            let check: unsafe extern "C" fn(*mut c_void, u32) -> i32 =
                symbol!("csmHasMocConsistency");
            let revive: unsafe extern "C" fn(*mut c_void, u32) -> *mut c_void =
                symbol!("csmReviveMocInPlace");
            let model_size: unsafe extern "C" fn(*const c_void) -> u32 =
                symbol!("csmGetSizeofModel");
            let init: unsafe extern "C" fn(*const c_void, ModelPtr, u32) -> ModelPtr =
                symbol!("csmInitializeModelInPlace");

            let moc_buffer = Aligned::new(bytes.len(), 64)?;
            let moc = moc_buffer.ptr.as_ptr().cast();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), moc_buffer.ptr.as_ptr(), bytes.len());
            let size =
                u32::try_from(bytes.len()).map_err(|_| Error::Invalid("MOC3 is too large"))?;
            let format = moc_version(moc, size);
            if format == 0 || format > latest() || format > 6 {
                return Err(Error::UnsupportedMoc(format));
            }
            if check(moc, size) != 1 {
                return Err(Error::Invalid("MOC3 failed Cubism's consistency check"));
            }
            let moc = NonNull::new(revive(moc, size))
                .ok_or(Error::Invalid("Cubism could not revive the MOC3"))?;
            let size = model_size(moc.as_ptr());
            if size == 0 || size > 512 * 1024 * 1024 {
                return Err(Error::Invalid("invalid Cubism model memory size"));
            }
            let model_buffer = Aligned::new(size as usize, 16)?;
            let ptr = NonNull::new(init(moc.as_ptr(), model_buffer.ptr.as_ptr().cast(), size))
                .ok_or(Error::Invalid("Cubism could not initialize the model"))?;

            let drawable_blend_modes: Option<Getter<i32>> = opt_symbol!("csmGetDrawableBlendModes");
            let offscreen = match (
                opt_symbol!("csmGetOffscreenCount"),
                opt_symbol!("csmGetOffscreenBlendModes"),
                opt_symbol!("csmGetOffscreenOpacities"),
                opt_symbol!("csmGetOffscreenOwnerIndices"),
                opt_symbol!("csmGetOffscreenMultiplyColors"),
                opt_symbol!("csmGetOffscreenScreenColors"),
                opt_symbol!("csmGetOffscreenMaskCounts"),
                opt_symbol!("csmGetOffscreenMasks"),
                opt_symbol!("csmGetOffscreenConstantFlags"),
                opt_symbol!("csmGetPartParentPartIndices"),
                opt_symbol!("csmGetPartOffscreenIndices"),
                opt_symbol!("csmGetDrawableParentPartIndices"),
            ) {
                (
                    Some(count),
                    Some(blend_modes),
                    Some(opacities),
                    Some(owners),
                    Some(multiply),
                    Some(screen),
                    Some(mask_counts),
                    Some(masks),
                    Some(constant_flags),
                    Some(part_parents),
                    Some(part_offscreens),
                    Some(drawable_parents),
                ) => Some(OffscreenCore {
                    count,
                    blend_modes,
                    opacities,
                    owners,
                    multiply,
                    screen,
                    mask_counts,
                    masks,
                    constant_flags,
                    part_parents,
                    part_offscreens,
                    drawable_parents,
                }),
                _ => None,
            };

            if format >= 6 && (drawable_blend_modes.is_none() || offscreen.is_none()) {
                return Err(Error::Invalid(
                    "Cubism Core 5.3 or newer is required for Cubism 5.3+ models",
                ));
            }

            let render_orders = *library
                .get(b"csmGetRenderOrders\0")
                .or_else(|_| library.get(b"csmGetDrawableRenderOrders\0"))?;
            let parameter_count: Count = symbol!("csmGetParameterCount");
            let parameter_ids: Getter<*const c_char> = symbol!("csmGetParameterIds");
            let parameter_min: Getter<f32> = symbol!("csmGetParameterMinimumValues");
            let parameter_max: Getter<f32> = symbol!("csmGetParameterMaximumValues");
            let parameter_default: Getter<f32> = symbol!("csmGetParameterDefaultValues");
            let parameter_repeats: Getter<i32> = symbol!("csmGetParameterRepeats");
            let model = ptr.as_ptr();
            let count = parameter_count(model);
            let ids = checked_slice(parameter_ids(model), count)?;
            let mins = checked_slice(parameter_min(model), count)?;
            let maxes = checked_slice(parameter_max(model), count)?;
            let defaults = checked_slice(parameter_default(model), count)?;
            let repeats = checked_slice(parameter_repeats(model), count)?;
            let mut parameters = HashMap::with_capacity(ids.len());
            for (index, &id) in ids.iter().enumerate() {
                let (min, max, default) = (mins[index], maxes[index], defaults[index]);
                if id.is_null()
                    || !min.is_finite()
                    || !max.is_finite()
                    || !(min..=max).contains(&default)
                {
                    return Err(Error::Invalid("invalid Core parameter data"));
                }
                let id = CStr::from_ptr(id)
                    .to_str()
                    .map_err(|_| Error::Invalid("invalid Cubism parameter name"))?;
                parameters.insert(
                    id.to_owned(),
                    Parameter {
                        index,
                        min,
                        max,
                        default,
                        repeat: repeats[index] != 0,
                    },
                );
            }
            let part_count: Count = symbol!("csmGetPartCount");
            let part_ids_getter: Getter<*const c_char> = symbol!("csmGetPartIds");
            let part_opacities: ValueArray = symbol!("csmGetPartOpacities");
            let raw_part_count = part_count(model);
            let raw_part_ids = checked_slice(part_ids_getter(model), raw_part_count)?;
            let opacities = checked_slice(part_opacities(model), raw_part_count)?;
            let mut parts = HashMap::with_capacity(raw_part_ids.len());
            let mut part_ids = Vec::with_capacity(raw_part_ids.len());
            for (index, &id) in raw_part_ids.iter().enumerate() {
                if id.is_null() || !opacities[index].is_finite() {
                    return Err(Error::Invalid("invalid Core part data"));
                }
                let id = CStr::from_ptr(id)
                    .to_str()
                    .map_err(|_| Error::Invalid("invalid Cubism part name"))?;
                let default = opacities[index].clamp(0.0, 1.0);
                part_ids.push(id.to_owned());
                parts.insert(
                    id.to_owned(),
                    Parameter {
                        index,
                        min: 0.0,
                        max: 1.0,
                        default,
                        repeat: false,
                    },
                );
            }
            let drawable_count: Count = symbol!("csmGetDrawableCount");
            let drawable_ids_getter: Getter<*const c_char> = symbol!("csmGetDrawableIds");
            let raw_drawable_count = drawable_count(model);
            let raw_drawable_ids = checked_slice(drawable_ids_getter(model), raw_drawable_count)?;
            let mut drawable_ids = Vec::with_capacity(raw_drawable_ids.len());
            for &id in raw_drawable_ids {
                if id.is_null() {
                    return Err(Error::Invalid("invalid Core drawable id"));
                }
                let id = CStr::from_ptr(id)
                    .to_str()
                    .map_err(|_| Error::Invalid("invalid Cubism drawable name"))?;
                drawable_ids.push(id.to_owned());
            }
            let core = Core {
                update: symbol!("csmUpdateModel"),
                canvas: symbol!("csmReadCanvasInfo"),
                count: drawable_count,
                render_orders,
                constant_flags: symbol!("csmGetDrawableConstantFlags"),
                dynamic_flags: symbol!("csmGetDrawableDynamicFlags"),
                textures: symbol!("csmGetDrawableTextureIndices"),
                opacity: symbol!("csmGetDrawableOpacities"),
                vertex_counts: symbol!("csmGetDrawableVertexCounts"),
                positions: symbol!("csmGetDrawableVertexPositions"),
                uvs: symbol!("csmGetDrawableVertexUvs"),
                index_counts: symbol!("csmGetDrawableIndexCounts"),
                indices: symbol!("csmGetDrawableIndices"),
                mask_counts: symbol!("csmGetDrawableMaskCounts"),
                masks: symbol!("csmGetDrawableMasks"),
                multiply: symbol!("csmGetDrawableMultiplyColors"),
                screen: symbol!("csmGetDrawableScreenColors"),
                parameter_values: symbol!("csmGetParameterValues"),
                part_opacities,
                drawable_blend_modes,
                offscreen,
                _library: library,
            };
            (core.update)(ptr.as_ptr());
            Ok(Self {
                ptr,
                _model_buffer: model_buffer,
                _moc_buffer: moc_buffer,
                core,
                parameters,
                parts,
                part_ids,
                drawable_ids,
                model_opacity: 1.0,
            })
        }
    }

    pub fn canvas(&self) -> Result<Canvas> {
        let mut canvas = Canvas {
            size: Point::default(),
            origin: Point::default(),
            pixels_per_unit: 0.0,
        };
        // SAFETY: model is live and all three outputs are initialized writable values.
        unsafe {
            (self.core.canvas)(
                self.ptr.as_ptr(),
                &mut canvas.size,
                &mut canvas.origin,
                &mut canvas.pixels_per_unit,
            )
        };
        if [canvas.size.x, canvas.size.y, canvas.pixels_per_unit]
            .iter()
            .any(|&value| !value.is_finite() || value <= 0.0)
            || !canvas.origin.x.is_finite()
            || !canvas.origin.y.is_finite()
        {
            return Err(Error::Invalid("invalid model canvas"));
        }
        Ok(canvas)
    }

    pub fn scene(&self) -> Result<Scene<'_>> {
        let model = self.ptr.as_ptr();
        let core = &self.core;
        // SAFETY: arrays returned by Core are tied to the live model. Borrowing
        // the model prevents parameter updates until these slices are released.
        unsafe {
            let count = (core.count)(model);
            if !(1..=8192).contains(&count) {
                return Err(Error::Invalid("invalid drawable count"));
            }
            let array = |getter: Getter<i32>| checked_slice(getter(model), count);
            let orders = array(core.render_orders)?;
            let textures = array(core.textures)?;
            let vertex_counts = array(core.vertex_counts)?;
            let index_counts = array(core.index_counts)?;
            let mask_counts = array(core.mask_counts)?;
            let flags = checked_slice((core.constant_flags)(model), count)?;
            let dynamic = checked_slice((core.dynamic_flags)(model), count)?;
            let opacities = checked_slice((core.opacity)(model), count)?;
            let positions = checked_slice((core.positions)(model), count)?;
            let uvs = checked_slice((core.uvs)(model), count)?;
            let indices = checked_slice((core.indices)(model), count)?;
            let masks = checked_slice((core.masks)(model), count)?;
            let multiply = checked_slice((core.multiply)(model), count)?;
            let screen = checked_slice((core.screen)(model), count)?;
            let blend_modes = match core.drawable_blend_modes {
                Some(getter) => Some(checked_slice(getter(model), count)?),
                None => None,
            };

            let offscreen_count = match &core.offscreen {
                Some(api) => {
                    let value = (api.count)(model);
                    if !(0..=8192).contains(&value) {
                        return Err(Error::Invalid("invalid offscreen count"));
                    }
                    value
                }
                None => 0,
            };

            let (drawable_parents, part_parents, part_offscreens, offscreens) = if offscreen_count
                > 0
            {
                let api = core
                    .offscreen
                    .as_ref()
                    .ok_or(Error::Invalid("missing Cubism offscreen API"))?;
                let part_count = self.part_ids.len();
                let part_count_i32 = i32::try_from(part_count)
                    .map_err(|_| Error::Invalid("Cubism part limit exceeded"))?;
                let drawable_parents = checked_slice((api.drawable_parents)(model), count)?;
                let raw_part_parents = checked_slice((api.part_parents)(model), part_count_i32)?;
                let raw_part_offscreens =
                    checked_slice((api.part_offscreens)(model), part_count_i32)?;
                let off_blends = checked_slice((api.blend_modes)(model), offscreen_count)?;
                let off_opacities = checked_slice((api.opacities)(model), offscreen_count)?;
                let off_owners = checked_slice((api.owners)(model), offscreen_count)?;
                let off_multiply = checked_slice((api.multiply)(model), offscreen_count)?;
                let off_screen = checked_slice((api.screen)(model), offscreen_count)?;
                let off_mask_counts = checked_slice((api.mask_counts)(model), offscreen_count)?;
                let off_masks = checked_slice((api.masks)(model), offscreen_count)?;
                let off_flags = checked_slice((api.constant_flags)(model), offscreen_count)?;

                let part_parents = raw_part_parents
                    .iter()
                    .map(|&index| optional_index(index, part_count, "part parent"))
                    .collect::<Result<Vec<_>>>()?;
                let part_offscreens = raw_part_offscreens
                    .iter()
                    .map(|&index| optional_index(index, offscreen_count as usize, "part offscreen"))
                    .collect::<Result<Vec<_>>>()?;
                let mut offscreens = Vec::with_capacity(offscreen_count as usize);
                for i in 0..offscreen_count as usize {
                    let owner_part = usize::try_from(off_owners[i])
                        .ok()
                        .filter(|&owner| owner < part_count)
                        .ok_or(Error::Invalid("invalid Cubism offscreen owner index"))?;
                    let mask_slice = checked_slice(off_masks[i], off_mask_counts[i])?;
                    if mask_slice
                        .iter()
                        .any(|&mask_index| mask_index < 0 || mask_index >= count)
                    {
                        return Err(Error::Invalid("invalid Cubism offscreen mask index"));
                    }
                    offscreens.push(Offscreen {
                        blend: ColorBlendMode::try_from(off_blends[i])?,
                        opacity: off_opacities[i],
                        owner_part,
                        multiply: off_multiply[i],
                        screen: off_screen[i],
                        masks: mask_slice,
                        flags: off_flags[i],
                    });
                }
                (
                    Some(drawable_parents),
                    part_parents,
                    part_offscreens,
                    offscreens,
                )
            } else {
                (None, Vec::new(), Vec::new(), Vec::new())
            };

            let part_count = self.part_ids.len();
            let mut meshes = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let blend = match blend_modes {
                    Some(modes) => ColorBlendMode::try_from(modes[i])?,
                    None => ColorBlendMode::try_from(i32::from(flags[i] & 3))?,
                };
                let parent_part = match drawable_parents {
                    Some(parents) => {
                        optional_index(parents[i], part_count, "drawable parent part")?
                    }
                    None => None,
                };
                meshes.push(Mesh {
                    order: orders[i],
                    flags: flags[i],
                    visible: dynamic[i] & 1 != 0,
                    texture: usize::try_from(textures[i])
                        .map_err(|_| Error::Invalid("negative texture index"))?,
                    opacity: opacities[i],
                    positions: checked_slice(positions[i], vertex_counts[i])?,
                    uvs: checked_slice(uvs[i], vertex_counts[i])?,
                    indices: checked_slice(indices[i], index_counts[i])?,
                    masks: checked_slice(masks[i], mask_counts[i])?,
                    multiply: multiply[i],
                    screen: screen[i],
                    blend,
                    parent_part,
                });
            }

            let mut scene = Scene {
                meshes,
                offscreens,
                part_parents,
                part_offscreens,
            };
            apply_model_opacity_to_scene(&mut scene, self.model_opacity)?;
            Ok(scene)
        }
    }

    pub fn part_ids(&self) -> &[String] {
        &self.part_ids
    }

    pub fn drawable_ids(&self) -> &[String] {
        &self.drawable_ids
    }

    pub fn model_opacity(&self) -> f32 {
        self.model_opacity
    }

    pub fn set_model_opacity(&mut self, opacity: f32) -> Result<bool> {
        if !opacity.is_finite() {
            return Err(Error::Invalid("model opacity must be finite"));
        }
        let clamped = opacity.clamp(0.0, 1.0);
        let changed = self.model_opacity != clamped;
        self.model_opacity = clamped;
        Ok(changed)
    }

    pub fn hit_test_drawable(&self, drawable_id: &str, canvas_x: f32, canvas_y: f32) -> bool {
        if !canvas_x.is_finite() || !canvas_y.is_finite() {
            return false;
        }
        let Ok(canvas) = self.canvas() else {
            return false;
        };
        let model_x = (canvas_x - canvas.origin.x) / canvas.pixels_per_unit;
        let model_y = (canvas.origin.y - canvas_y) / canvas.pixels_per_unit;
        self.hit_test_drawable_model(drawable_id, model_x, model_y)
    }

    pub fn hit_test_drawable_model(&self, drawable_id: &str, model_x: f32, model_y: f32) -> bool {
        if !model_x.is_finite() || !model_y.is_finite() {
            return false;
        }
        let model = self.ptr.as_ptr();
        let core = &self.core;
        // SAFETY: arrays returned by Core are tied to the live model while `&self` is borrowed.
        unsafe {
            let count = (core.count)(model);
            if !(1..=8192).contains(&count) {
                return false;
            }
            let Ok(dynamic) = checked_slice((core.dynamic_flags)(model), count) else {
                return false;
            };
            let Ok(vertex_counts) = checked_slice((core.vertex_counts)(model), count) else {
                return false;
            };
            let Ok(positions) = checked_slice((core.positions)(model), count) else {
                return false;
            };
            let Ok(index_counts) = checked_slice((core.index_counts)(model), count) else {
                return false;
            };
            let Ok(indices) = checked_slice((core.indices)(model), count) else {
                return false;
            };

            for (i, id) in self.drawable_ids.iter().enumerate() {
                if id != drawable_id || i >= count as usize {
                    continue;
                }
                let Ok(verts) = checked_slice(positions[i], vertex_counts[i]) else {
                    continue;
                };
                let Ok(tris) = checked_slice(indices[i], index_counts[i]) else {
                    continue;
                };
                if hit_test_mesh(dynamic[i] & 1 != 0, verts, tris, model_x, model_y) {
                    return true;
                }
            }
        }
        false
    }

    pub fn default_pose(&self) -> ParameterPose {
        self.parameters
            .iter()
            .map(|(id, parameter)| (id.clone(), parameter.default))
            .collect()
    }

    pub fn parameter_ranges(&self) -> BTreeMap<String, crate::physics::ParameterRange> {
        self.parameters
            .iter()
            .map(|(name, p)| {
                (
                    name.clone(),
                    crate::physics::ParameterRange {
                        minimum: p.min,
                        default: p.default,
                        maximum: p.max,
                    },
                )
            })
            .collect()
    }

    pub fn default_model_pose(&self) -> ModelPose {
        ModelPose {
            parameters: self.default_pose(),
            parts: self
                .parts
                .iter()
                .map(|(name, part)| (name.clone(), part.default))
                .collect(),
            model_opacity: 1.0,
            eye_blink: None,
            lip_sync: None,
        }
    }

    pub fn apply_model_pose(&mut self, pose: &ModelPose) -> Result<bool> {
        if !pose.model_opacity.is_finite() {
            return Err(Error::Invalid("model opacity must be finite"));
        }
        let next_opacity = pose.model_opacity.clamp(0.0, 1.0);
        let changed_values = self.set_values(
            pose.parameters
                .iter()
                .map(|(name, &value)| (name.as_str(), value)),
            pose.parts
                .iter()
                .map(|(name, &value)| (name.as_str(), value)),
        )?;
        let changed_opacity = self.model_opacity != next_opacity;
        self.model_opacity = next_opacity;
        Ok(changed_values || changed_opacity)
    }

    pub fn set_parameter(&mut self, name: &str, value: f32) -> Result<bool> {
        self.set_parameters([(name, value)])
    }

    pub fn set_parameters<'a>(
        &mut self,
        updates: impl IntoIterator<Item = (&'a str, f32)>,
    ) -> Result<bool> {
        self.set_values(updates, std::iter::empty())
    }

    fn set_values<'a>(
        &mut self,
        parameters: impl IntoIterator<Item = (&'a str, f32)>,
        parts: impl IntoIterator<Item = (&'a str, f32)>,
    ) -> Result<bool> {
        let parameters = stage_values(&self.parameters, parameters)?;
        let parts = stage_values(&self.parts, parts)?;
        let model = self.ptr.as_ptr();
        // SAFETY: both update lists contain checked indices from this model.
        // The model owns distinct writable arrays until the update completes.
        unsafe {
            let values = (self.core.parameter_values)(model);
            let opacities = (self.core.part_opacities)(model);
            if (!parameters.is_empty() && values.is_null())
                || (!parts.is_empty() && opacities.is_null())
            {
                return Err(Error::Invalid("invalid Core pose values"));
            }
            let changed_parameters = apply_values(values, &parameters);
            let changed_parts = apply_values(opacities, &parts);
            let changed = changed_parameters || changed_parts;
            if changed {
                (self.core.update)(model);
            }
            Ok(changed)
        }
    }
}

fn optional_index(index: i32, limit: usize, _label: &str) -> Result<Option<usize>> {
    if index == -1 {
        return Ok(None);
    }
    usize::try_from(index)
        .ok()
        .filter(|&value| value < limit)
        .map(Some)
        .ok_or(Error::Invalid("invalid Cubism hierarchy index"))
}

fn stage_values<'a>(
    descriptors: &HashMap<String, Parameter>,
    updates: impl IntoIterator<Item = (&'a str, f32)>,
) -> Result<Vec<(usize, f32)>> {
    updates
        .into_iter()
        .filter_map(|(id, value)| {
            let descriptor = descriptors.get(id)?;
            Some(if value.is_finite() {
                Ok((
                    descriptor.index,
                    wrap_or_clamp_parameter(
                        value,
                        descriptor.min,
                        descriptor.max,
                        descriptor.repeat,
                    ),
                ))
            } else {
                Err(Error::Invalid("pose channel value must be finite"))
            })
        })
        .collect()
}

pub(crate) fn wrap_or_clamp_parameter(value: f32, min: f32, max: f32, repeat: bool) -> f32 {
    if !repeat {
        return value.clamp(min, max);
    }
    let span = f64::from(max) - f64::from(min);
    if !span.is_finite() || span <= 0.0 {
        return min;
    }
    if (min..=max).contains(&value) {
        return value;
    }
    let offset = (f64::from(value) - f64::from(min)).rem_euclid(span);
    ((f64::from(min) + offset) as f32).clamp(min, max)
}

pub(crate) fn apply_model_opacity_to_scene(
    scene: &mut Scene<'_>,
    model_opacity: f32,
) -> Result<()> {
    let model_opacity = model_opacity.clamp(0.0, 1.0);
    if model_opacity == 1.0 {
        return Ok(());
    }
    if scene.offscreens.is_empty() {
        for mesh in &mut scene.meshes {
            mesh.opacity *= model_opacity;
        }
        return Ok(());
    }
    let part_enclosing = resolve_part_enclosing(&scene.part_parents, &scene.part_offscreens)?;
    let part_count = scene.part_parents.len();
    for offscreen in &mut scene.offscreens {
        if offscreen.owner_part >= part_count {
            return Err(Error::Invalid("invalid Cubism offscreen owner index"));
        }
        let is_nested = scene.part_parents[offscreen.owner_part]
            .and_then(|parent_part| part_enclosing[parent_part])
            .is_some();
        if !is_nested {
            offscreen.opacity *= model_opacity;
        }
    }
    for mesh in &mut scene.meshes {
        if mesh.parent_part.is_some_and(|index| index >= part_count) {
            return Err(Error::Invalid("invalid Cubism drawable parent part index"));
        }
        let is_nested = mesh
            .parent_part
            .and_then(|part| part_enclosing[part])
            .is_some();
        if !is_nested {
            mesh.opacity *= model_opacity;
        }
    }
    Ok(())
}

pub(crate) fn hit_test_mesh(
    visible: bool,
    positions: &[Point],
    indices: &[u16],
    x: f32,
    y: f32,
) -> bool {
    visible && hit_test_triangles(positions, indices, x, y)
}

pub(crate) fn hit_test_triangles(positions: &[Point], indices: &[u16], x: f32, y: f32) -> bool {
    let (triangles, remainder) = indices.as_chunks::<3>();
    if !x.is_finite()
        || !y.is_finite()
        || positions.is_empty()
        || triangles.is_empty()
        || !remainder.is_empty()
    {
        return false;
    }
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in positions {
        if !p.x.is_finite() || !p.y.is_finite() {
            return false;
        }
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    if x < min_x || x > max_x || y < min_y || y > max_y {
        return false;
    }
    for &[i0, i1, i2] in triangles {
        let (Some(&a), Some(&b), Some(&c)) = (
            positions.get(usize::from(i0)),
            positions.get(usize::from(i1)),
            positions.get(usize::from(i2)),
        ) else {
            return false;
        };
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area == 0.0 || !area.is_finite() {
            continue;
        }
        let e0 = (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
        let e1 = (c.x - b.x) * (y - b.y) - (c.y - b.y) * (x - b.x);
        let e2 = (a.x - c.x) * (y - c.y) - (a.y - c.y) * (x - c.x);
        let inside = if area > 0.0 {
            e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0
        } else {
            e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0
        };
        if inside {
            return true;
        }
    }
    false
}

unsafe fn apply_values(values: *mut f32, updates: &[(usize, f32)]) -> bool {
    let mut changed = false;
    for &(index, value) in updates {
        // SAFETY: the caller uses live, exclusive Core arrays and validated indices.
        let target = unsafe { &mut *values.add(index) };
        if *target != value {
            *target = value;
            changed = true;
        }
    }
    changed
}

/// Core guarantees the backing allocation for each documented array/count pair.
unsafe fn checked_slice<'a, T>(ptr: *const T, count: i32) -> Result<&'a [T]> {
    if count == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() || !(1..=1_000_000).contains(&count) {
        return Err(Error::Invalid("invalid Cubism array"));
    }
    // SAFETY: the caller uses a valid pointer/count pair from the live Core model.
    Ok(unsafe { slice::from_raw_parts(ptr, count as usize) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::ColorBlendMode;

    #[test]
    fn repeat_parameter_wraps_and_clamps_non_repeat() {
        assert_eq!(wrap_or_clamp_parameter(200.0, -180.0, 180.0, false), 180.0);
        assert_eq!(
            wrap_or_clamp_parameter(-200.0, -180.0, 180.0, false),
            -180.0
        );
        assert!((wrap_or_clamp_parameter(190.0, -180.0, 180.0, true) - (-170.0)).abs() < 1e-5);
        assert!((wrap_or_clamp_parameter(-190.0, -180.0, 180.0, true) - 170.0).abs() < 1e-5);
        assert!((wrap_or_clamp_parameter(540.0, -180.0, 180.0, true) - (-180.0)).abs() < 1e-5);
        assert_eq!(wrap_or_clamp_parameter(180.0, -180.0, 180.0, true), 180.0);
        assert_eq!(wrap_or_clamp_parameter(-180.0, -180.0, 180.0, true), -180.0);
        assert_eq!(wrap_or_clamp_parameter(42.0, 5.0, 5.0, true), 5.0);
    }

    #[test]
    fn model_opacity_applies_to_root_only_without_double_applying_offscreens() {
        static POS: [Point; 3] = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 0.0, y: 1.0 },
        ];
        static IDX: [u16; 3] = [0, 1, 2];
        let make_mesh = |order: i32, opacity: f32, parent_part: Option<usize>| Mesh {
            order,
            flags: 0,
            visible: true,
            texture: 0,
            opacity,
            positions: &POS,
            uvs: &POS,
            indices: &IDX,
            masks: &[],
            multiply: [1.0; 4],
            screen: [0.0; 4],
            blend: ColorBlendMode::Normal,
            parent_part,
        };
        let make_offscreen = |owner_part: usize, opacity: f32| Offscreen {
            blend: ColorBlendMode::Normal,
            opacity,
            owner_part,
            multiply: [1.0; 4],
            screen: [0.0; 4],
            masks: &[],
            flags: 0,
        };
        let mut scene = Scene {
            meshes: vec![
                make_mesh(0, 0.8, Some(0)),
                make_mesh(1, 0.6, Some(1)),
                make_mesh(2, 0.9, Some(2)),
                make_mesh(3, 1.0, None),
            ],
            offscreens: vec![make_offscreen(1, 0.5), make_offscreen(2, 0.7)],
            part_parents: vec![None, Some(0), Some(1)],
            part_offscreens: vec![None, Some(0), Some(1)],
        };
        apply_model_opacity_to_scene(&mut scene, 0.5).unwrap();
        assert!((scene.meshes[0].opacity - 0.4).abs() < 1e-6);
        assert!((scene.meshes[1].opacity - 0.6).abs() < 1e-6);
        assert!((scene.meshes[2].opacity - 0.9).abs() < 1e-6);
        assert!((scene.meshes[3].opacity - 0.5).abs() < 1e-6);
        assert!((scene.offscreens[0].opacity - 0.25).abs() < 1e-6);
        assert!((scene.offscreens[1].opacity - 0.7).abs() < 1e-6);
    }

    #[test]
    fn triangle_hit_test_handles_hits_misses_invisible_and_holes() {
        // Outer square [0, 4] x [0, 4] with interior hole [1, 3] x [1, 3].
        let positions = [
            Point { x: 0.0, y: 0.0 }, // 0
            Point { x: 4.0, y: 0.0 }, // 1
            Point { x: 4.0, y: 4.0 }, // 2
            Point { x: 0.0, y: 4.0 }, // 3
            Point { x: 1.0, y: 1.0 }, // 4
            Point { x: 3.0, y: 1.0 }, // 5
            Point { x: 3.0, y: 3.0 }, // 6
            Point { x: 1.0, y: 3.0 }, // 7
        ];
        // Mix CCW and CW winding across the 8 border triangles.
        let indices: [u16; 24] = [
            0, 1, 5, 0, 5, 4, // bottom
            1, 2, 6, 1, 6, 5, // right
            2, 6, 7, 2, 7, 3, // top (CW)
            3, 7, 4, 3, 4, 0, // left (CW)
        ];
        assert!(hit_test_mesh(true, &positions, &indices, 0.5, 0.5));
        assert!(hit_test_mesh(true, &positions, &indices, 2.0, 3.5));
        assert!(!hit_test_mesh(true, &positions, &indices, 2.0, 2.0)); // inside hole
        assert!(!hit_test_mesh(true, &positions, &indices, 5.0, 2.0)); // outside AABB
        assert!(!hit_test_mesh(false, &positions, &indices, 0.5, 0.5)); // invisible
        assert!(!hit_test_mesh(true, &positions, &indices, f32::NAN, 0.5));
    }
}
