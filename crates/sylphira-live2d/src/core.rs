use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::slice;

use crate::scene::{ColorBlendMode, Mesh, Offscreen, Point, Scene};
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
    part_count: usize,
}

struct Parameter {
    index: usize,
    min: f32,
    max: f32,
    default: f32,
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
            if size == 0 || size > 128 * 1024 * 1024 {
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
            let model = ptr.as_ptr();
            let count = parameter_count(model);
            let ids = checked_slice(parameter_ids(model), count)?;
            let mins = checked_slice(parameter_min(model), count)?;
            let maxes = checked_slice(parameter_max(model), count)?;
            let defaults = checked_slice(parameter_default(model), count)?;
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
                    },
                );
            }
            let part_count: Count = symbol!("csmGetPartCount");
            let part_ids: Getter<*const c_char> = symbol!("csmGetPartIds");
            let part_opacities: ValueArray = symbol!("csmGetPartOpacities");
            let raw_part_count = part_count(model);
            let ids = checked_slice(part_ids(model), raw_part_count)?;
            let opacities = checked_slice(part_opacities(model), raw_part_count)?;
            let mut parts = HashMap::with_capacity(ids.len());
            for (index, &id) in ids.iter().enumerate() {
                if id.is_null() || !opacities[index].is_finite() {
                    return Err(Error::Invalid("invalid Core part data"));
                }
                let id = CStr::from_ptr(id)
                    .to_str()
                    .map_err(|_| Error::Invalid("invalid Cubism part name"))?;
                let default = opacities[index].clamp(0.0, 1.0);
                parts.insert(
                    id.to_owned(),
                    Parameter {
                        index,
                        min: 0.0,
                        max: 1.0,
                        default,
                    },
                );
            }
            let core = Core {
                update: symbol!("csmUpdateModel"),
                canvas: symbol!("csmReadCanvasInfo"),
                count: symbol!("csmGetDrawableCount"),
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
                part_count: ids.len(),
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
                let part_count_i32 = i32::try_from(self.part_count)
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
                    .map(|&index| optional_index(index, self.part_count, "part parent"))
                    .collect::<Result<Vec<_>>>()?;
                let part_offscreens = raw_part_offscreens
                    .iter()
                    .map(|&index| optional_index(index, offscreen_count as usize, "part offscreen"))
                    .collect::<Result<Vec<_>>>()?;
                let mut offscreens = Vec::with_capacity(offscreen_count as usize);
                for i in 0..offscreen_count as usize {
                    let owner_part = usize::try_from(off_owners[i])
                        .ok()
                        .filter(|&owner| owner < self.part_count)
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

            let mut meshes = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let blend = match blend_modes {
                    Some(modes) => ColorBlendMode::try_from(modes[i])?,
                    None => ColorBlendMode::try_from(i32::from(flags[i] & 3))?,
                };
                let parent_part = match drawable_parents {
                    Some(parents) => {
                        optional_index(parents[i], self.part_count, "drawable parent part")?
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

            Ok(Scene {
                meshes,
                offscreens,
                part_parents,
                part_offscreens,
            })
        }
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
        }
    }

    pub fn apply_model_pose(&mut self, pose: &ModelPose) -> Result<bool> {
        self.set_values(
            pose.parameters
                .iter()
                .map(|(name, &value)| (name.as_str(), value)),
            pose.parts
                .iter()
                .map(|(name, &value)| (name.as_str(), value)),
        )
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
                    value.clamp(descriptor.min, descriptor.max),
                ))
            } else {
                Err(Error::Invalid("pose channel value must be finite"))
            })
        })
        .collect()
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
