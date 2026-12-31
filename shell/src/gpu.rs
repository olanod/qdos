//! The GPU, through a Vulkan driver this module loads itself, with no Vulkan loader:
//! it draws the scene into the display's buffers, imported as linear images, each
//! with a depth buffer of its own and a vertex buffer of its frame's boxes and quads'
//! vertices. First the boxes, in one draw, each an instance of the unit cube
//! uploaded as it opens, opaque and writing depth; then the quads, with one texture
//! uploaded as it opens, in the scene's runs, each opaque or blended. They are tested
//! against the boxes' depth but do not write it, so that a box hides what is behind it
//! and the quads still go over each other in their order. Side by side, each eye's
//! half is drawn so in turn, through its own clip, from the same boxes and vertices,
//! copied once. The world (`world.rs`), if any, is behind them: in a window drawn first of
//! all, and on a display into an image of its own, for the display to lay them over. The
//! shell's Vulkan calls, all `unsafe`, are here and in the modules below: Vulkan's API is C's.

use std::{
    collections::HashSet,
    ffi::CStr,
    io::Cursor,
    iter,
    mem::{self, ManuallyDrop},
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd},
    path::Path,
    ptr, slice,
    sync::{Arc, Once},
    time::Duration,
};

use ash::{ext, khr, vk};
use panels::Atlas;
use rustix::time::ClockId;
use scenery::HORIZON;
use spatial::Matrix;

use crate::{
    Result, clock, failed,
    scene::{self, CUBE, Eye, Instance, Kind, MAX_BOXES, MAX_VERTICES, PANELS, Point, Run, Scene, Vertex},
};

mod moves;
mod near;
mod picture;
mod screen;
mod sharp;
mod sight;
mod sway;
pub mod window;
mod world;

pub use picture::Picture;
pub use screen::Looked;
pub(crate) use screen::{Fills, Glass, MOST, Small};
pub use sharp::in_order;
pub(crate) use sight::Seen;
pub(crate) use world::GIVEN;
pub use world::{Backdrop, Thing, Things, World};
#[cfg(test)]
pub(crate) use {screen::tests::board, world::tests::cube};

use moves::Place;
use picture::{PART, Reader, Used};
use world::PLACES;

/// The longest a wait for the GPU may take: a frame takes milliseconds. Past it the
/// GPU counts as hung.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(2);
/// The display's buffers are padded to rows of a multiple of this many pixels, for a
/// GPU that draws only rows of whole units, as Mesa's PowerVR driver does: of its
/// PBE's line stride.
pub const ROW_PIXELS: u32 = 64;

/// The display's buffers: XRGB8888, a pixel in 4 bytes, blue first.
const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
/// `DRM_FORMAT_MOD_LINEAR`: rows one after the other, the only layout the A733's
/// display reads.
const LINEAR: u64 = 0;

/// The atlas's format: one channel, a byte.
const ATLAS_FORMAT: vk::Format = vk::Format::R8_UNORM;
/// Where a target's vertex buffer has its quads' vertices: after its boxes. And where the places of a world's
/// parts: after those.
const VERTICES_AT: usize = size_of::<[Instance; MAX_BOXES]>();
const PLACES_AT: usize = VERTICES_AT + size_of::<[Vertex; MAX_VERTICES]>();
const _: () =
    assert!(VERTICES_AT.is_multiple_of(align_of::<Vertex>()) && PLACES_AT.is_multiple_of(align_of::<Place>()));

/// The shaders that push constants are told to.
const STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw());

/// A shader: what it is called, for the log, and its SPIR-V, whose only entry point is `main`.
#[derive(Clone, Copy)]
struct Shader {
    name: &'static str,
    code: &'static [u8],
}

/// The [`Shader`] that is this function of `boxes.wgsl` and so on, as the build script compiled it.
macro_rules! shader {
    ($file:literal, $function:literal) => {
        Shader {
            name: concat!($file, ".", $function),
            code: include_bytes!(concat!(env!("OUT_DIR"), "/shaders/", $file, ".", $function, ".spv")),
        }
    };
}
use shader;

/// What it draws with: the display's buffers as dma-bufs, in their linear layout,
/// handed back to the display, which waits for a sync file of the frame.
const EXTENSIONS: [&CStr; 5] = [
    khr::external_memory_fd::NAME,
    ext::external_memory_dma_buf::NAME,
    ext::image_drm_format_modifier::NAME,
    khr::external_semaphore_fd::NAME,
    ext::queue_family_foreign::NAME,
];

/// The GPU, ready to draw.
pub struct Gpu {
    device: Arc<ash::Device>,
    family: u32,
    queue: vk::Queue,
    /// Its kinds of memory.
    memory: vk::PhysicalDeviceMemoryProperties,
    memory_fd: khr::external_memory_fd::Device,
    semaphore_fd: khr::external_semaphore_fd::Device,
    /// The format of what it draws into, and that of the depth buffers.
    format: vk::Format,
    depth_format: vk::Format,
    render_pass: vk::RenderPass,
    /// What draws the boxes, and the unit cube.
    boxes: Pipeline,
    cube: ManuallyDrop<Mesh>,
    /// What draws the opaque quads, the blended ones, and pictures, and the view on a screen, but for its ground; and
    /// the atlas, as the blended ones' fragment shader samples it.
    opaque: Pipeline,
    blended: Pipeline,
    pictured: Pipeline,
    on_screen: Pipeline,
    atlas: ManuallyDrop<Images>,
    /// Of the set of the atlas, and of that of each picture.
    texture_layout: vk::DescriptorSetLayout,
    reader: Reader,
    commands: vk::CommandPool,
    /// As the driver names it.
    pub name: String,
}

/// What `quads.wgsl` is told, as it lays it out: the clip; the size of a picture's place, or of the opening before a
/// view on a screen, and the radius of its corners; and how much of that view shows, to which eye, where the opening
/// is, and the colour of its ground.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Told {
    clip: Matrix,
    size: [f32; 2],
    radius: f32,
    shows: f32,
    eye: [f32; 3],
    opening: f32,
    ground: [f32; 4],
}

/// A pipeline, and its layout.
struct Pipeline {
    layout: vk::PipelineLayout,
    handle: vk::Pipeline,
}

/// Triangles, in a buffer: their corners, then, from `indices_at` on, so many indices of them.
/// Dropped, it is destroyed: once nothing uses it.
struct Mesh {
    device: Arc<ash::Device>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    indices_at: u64,
    indices: u32,
}

impl Mesh {
    /// Binds the corners as the first vertex buffer, and the indices, to draw `indices` of them.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded.
    unsafe fn bind(&self, commands: vk::CommandBuffer) {
        // SAFETY: as the caller ensures.
        unsafe {
            self.device.cmd_bind_vertex_buffers(commands, 0, &[self.buffer], &[0]);
            self.device.cmd_bind_index_buffer(commands, self.buffer, self.indices_at, vk::IndexType::UINT16);
        }
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// An image the GPU draws into, with a depth buffer of its own.
struct Canvas {
    image: vk::Image,
    /// The image's memory, if both are its own, and not a swapchain's.
    own: Option<vk::DeviceMemory>,
    extent: vk::Extent2D,
    /// The views of the image and of its depth buffer, that buffer, and its memory.
    views: [vk::ImageView; 2],
    depth: (vk::Image, vk::DeviceMemory),
    framebuffer: vk::Framebuffer,
}

/// What the GPU draws a frame into, as one of the display's buffers.
pub struct Target {
    canvas: Canvas,
    /// What a world behind its frames is drawn on, for a display that lays the frame over it: the
    /// frame is then clear where it shows nothing. Without one the world is drawn in the frame. And
    /// the background that it shows alone, since a frame without a world.
    behind: Option<(Canvas, Option<[f32; 4]>)>,
    /// The vertex buffer its frame reads: its boxes, then its quads' vertices, then the places of what is
    /// in a world. It is mapped, and written at each frame, once its last frame is drawn.
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// The boxes its frame draws, at the start of the buffer.
    boxes: &'static mut [Instance],
    /// The vertices of the quads its frame draws, after the boxes.
    vertices: &'static mut [Vertex],
    /// Where the parts of the things in the world are that its frame draws, after the vertices.
    places: &'static mut [Place],
    commands: vk::CommandBuffer,
    /// Signalled once its last frame is drawn.
    drawn: vk::Fence,
    /// Signalled with it, for what shows the frame: a display gets it as a sync file.
    shown: vk::Semaphore,
    used: Used,
}

impl Gpu {
    /// Loads the Vulkan driver at `driver`, opens its first GPU, and uploads `atlas`
    /// for the quads and the unit cube for the boxes. Nothing it keeps is destroyed,
    /// and the driver is never unloaded: the process ends with the GPU, and after a
    /// timeout it must not wait for it.
    pub fn open(driver: &Path, atlas: &Atlas) -> Result<Gpu> {
        // SAFETY: a Vulkan driver runs no code at its load that the process must
        // prepare for.
        let driver = unsafe { libloading::Library::new(driver) }.map_err(failed("no Vulkan driver"))?;
        // SAFETY: the symbols are the loader-driver interface's, of these types, and
        // the driver is never unloaded.
        let entry = unsafe {
            type Negotiate = unsafe extern "system" fn(*mut u32) -> vk::Result;
            let negotiate = driver
                .get::<Negotiate>(b"vk_icdNegotiateLoaderICDInterfaceVersion\0")
                .map_err(failed("no Vulkan driver"))?;
            let get_instance_proc_addr = *driver
                .get::<vk::PFN_vkGetInstanceProcAddr>(b"vk_icdGetInstanceProcAddr\0")
                .map_err(failed("no Vulkan driver"))?;
            // The latest the specification has; the driver lowers it to its own.
            let mut version = 7;
            negotiate(&mut version).result().map_err(failed("negotiating the loader interface"))?;
            mem::forget(driver);
            ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr })
        };
        // SAFETY: every Vulkan call below gets valid handles and structures, and
        // none of their objects is destroyed but by `upload`, `pipeline`, `whole` and `free`, once done with.
        unsafe {
            let app = vk::ApplicationInfo::default().application_name(c"qdos-shell").api_version(vk::API_VERSION_1_2);
            let instance = entry
                .create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)
                .map_err(failed("creating the instance"))?;
            let physicals = instance.enumerate_physical_devices().map_err(failed("enumerating the GPUs"))?;
            let physical = *physicals.first().ok_or("no GPU: the Vulkan driver found none")?;
            check(&instance, physical)?;
            let family = instance
                .get_physical_device_queue_family_properties(physical)
                .iter()
                .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .ok_or("the GPU lacks a graphics queue")? as u32;
            Gpu::new(&instance, physical, family, &EXTENSIONS, FORMAT, atlas)
        }
    }

    /// `physical`, a GPU of `instance`, with its `extensions`, ready to draw on a queue of
    /// `family` into images of `format`, `atlas` and the unit cube uploaded.
    ///
    /// # Safety
    /// They are valid, and the family's queues draw.
    unsafe fn new(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        family: u32,
        extensions: &[&CStr],
        format: vk::Format,
        atlas: &Atlas,
    ) -> Result<Gpu> {
        // SAFETY: as in `open`.
        unsafe {
            let properties = instance.get_physical_device_properties(physical);
            let name = properties.device_name_as_c_str().unwrap_or(c"?").to_string_lossy().into_owned();
            let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
            let extensions: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
            let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&extensions);
            let device = instance.create_device(physical, &info, None).map_err(failed("creating the device"))?;
            let device = Arc::new(device);
            let queue = device.get_device_queue(family, 0);
            let memory_fd = khr::external_memory_fd::Device::new(instance, &device);
            let semaphore_fd = khr::external_semaphore_fd::Device::new(instance, &device);
            let memory = instance.get_physical_device_memory_properties(physical);
            let pool = vk::CommandPoolCreateInfo::default()
                .queue_family_index(family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            let commands = device.create_command_pool(&pool, None).map_err(failed("creating the command pool"))?;
            let size = [atlas.width, atlas.height];
            let texture = upload(&device, &memory, queue, commands, ATLAS_FORMAT, size, &[atlas.texels])?;
            let sampler = linear(vk::SamplerAddressMode::CLAMP_TO_EDGE);
            let (texture_layout, _) = set_layout(&device, 1, &sampler)?;
            let atlas = ManuallyDrop::new(images(&device, texture_layout, vec![texture])?);
            let depth_format = depth_format(instance, physical);
            let render_pass = render_pass(&device, format, depth_format)?;
            let (float3, float4) = (vk::Format::R32G32B32_SFLOAT, vk::Format::R32G32B32A32_SFLOAT);
            let (rgba, model) = (vk::Format::R8G8B8A8_UNORM, mem::offset_of!(Instance, model));
            // A box's model is read by its columns. Its 7 attributes, from 2 bindings,
            // are within what every Vulkan GPU takes: 16 attributes, 16 bindings.
            let column = size_of::<[f32; 4]>();
            let boxes = Draws {
                vertex: shader!("boxes", "vs_main"),
                fragment: shader!("boxes", "fs_main"),
                constants: size_of::<Matrix>(),
                sets: &[],
                bindings: &[
                    Binding {
                        stride: size_of::<Point>(),
                        rate: vk::VertexInputRate::VERTEX,
                        attributes: &[(float3, mem::offset_of!(Point, at)), (float3, mem::offset_of!(Point, normal))],
                    },
                    Binding {
                        stride: size_of::<Instance>(),
                        rate: vk::VertexInputRate::INSTANCE,
                        attributes: &[
                            (float4, model),
                            (float4, model + column),
                            (float4, model + 2 * column),
                            (float4, model + 3 * column),
                            (rgba, mem::offset_of!(Instance, color)),
                        ],
                    },
                ],
                closed: true,
                blended: false,
            };
            let quads = Draws {
                vertex: shader!("quads", "vs_main"),
                fragment: shader!("quads", "fs_main"),
                constants: size_of::<Told>(),
                sets: &[texture_layout],
                bindings: &[Binding {
                    stride: size_of::<Vertex>(),
                    rate: vk::VertexInputRate::VERTEX,
                    attributes: &[
                        (float3, mem::offset_of!(Vertex, at)),
                        (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
                        (rgba, mem::offset_of!(Vertex, color)),
                        (rgba, mem::offset_of!(Vertex, inner)),
                    ],
                }],
                closed: false,
                blended: true,
            };
            let opaque = Draws { fragment: shader!("quads", "fs_opaque"), blended: false, ..quads };
            let pictured = Draws { fragment: shader!("quads", "fs_picture"), ..quads };
            let made = |draws| pipeline(&device, render_pass, draws);
            let (boxes, opaque, blended, pictured) = (made(&boxes)?, made(&opaque)?, made(&quads)?, made(&pictured)?);
            let (vertex, fragment) = (shader!("quads", "vs_screen"), shader!("quads", "fs_screen"));
            let on_screen = made(&Draws { vertex, fragment, ..quads })?;
            let reader = Reader::new(device.clone(), memory, texture_layout)?;
            let cube = ManuallyDrop::new(mesh(&device, &memory, &CUBE.0, &CUBE.1)?);
            Ok(Gpu {
                device,
                family,
                queue,
                memory,
                memory_fd,
                semaphore_fd,
                format,
                depth_format,
                render_pass,
                boxes,
                cube,
                opaque,
                blended,
                pictured,
                on_screen,
                atlas,
                texture_layout,
                reader,
                commands,
                name,
            })
        }
    }

    /// The display's buffer `dmabuf` of `size` bytes, `width` by `height` pixels of
    /// 8 bits each of blue, green, red and alpha in rows of `pitch` bytes, as a target to
    /// draw into. Refused if the driver needs more than `size` bytes for it.
    pub fn target(&self, dmabuf: OwnedFd, size: u64, width: u32, height: u32, pitch: u32) -> Result<Target> {
        let canvas = self.canvas(dmabuf, size, width, height, pitch)?;
        let mut export =
            vk::ExportSemaphoreCreateInfo::default().handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: the canvas is of `device`, and the structure valid.
        unsafe { self.target_on(canvas, &vk::SemaphoreCreateInfo::default().push_next(&mut export)) }
    }

    /// Has a world behind the frames of `target` drawn apart from them, into the display's
    /// buffer `dmabuf`, which is as `target` says of one, and may be smaller than the target's.
    /// Without a world the background alone is drawn there, once.
    pub fn apart(
        &self,
        target: &mut Target,
        dmabuf: OwnedFd,
        size: u64,
        width: u32,
        height: u32,
        pitch: u32,
    ) -> Result<()> {
        target.behind = Some((self.canvas(dmabuf, size, width, height, pitch)?, None));
        Ok(())
    }

    /// Has all of the frames of `target` drawn in one again, as before `apart`, once its last is drawn.
    pub fn whole(&self, target: &mut Target) -> Result<()> {
        // SAFETY: the fence and the canvas are of `device`, and that is no longer in use once the fence signalled.
        unsafe {
            wait(&self.device, target.drawn)?;
            target.behind.take().into_iter().for_each(|(canvas, _)| self.destroy(canvas));
        }
        Ok(())
    }

    /// Lets go of `target`, once its last frame is drawn, and so of the display's buffers it draws into.
    pub fn free(&self, target: Target) -> Result<()> {
        let device = &self.device;
        // SAFETY: all of it is of `device`, and no longer in use once the fence signalled.
        unsafe {
            wait(device, target.drawn)?;
            let Target { canvas, behind, buffer, memory, commands, drawn, shown, mut used, .. } = target;
            used.done(&self.reader);
            drop(used);
            iter::once(canvas).chain(behind.map(|(canvas, _)| canvas)).for_each(|canvas| self.destroy(canvas));
            device.destroy_buffer(buffer, None);
            device.free_memory(memory, None);
            device.free_command_buffers(self.commands, &[commands]);
            device.destroy_fence(drawn, None);
            device.destroy_semaphore(shown, None);
        }
        Ok(())
    }

    /// Destroys `canvas`, but for the image of a swapchain.
    ///
    /// # Safety
    /// It is of `device`, and not in use.
    unsafe fn destroy(&self, Canvas { image, own, views, depth, framebuffer, .. }: Canvas) {
        // SAFETY: as the caller ensures.
        unsafe {
            self.device.destroy_framebuffer(framebuffer, None);
            views.into_iter().for_each(|view| self.device.destroy_image_view(view, None));
            for (image, memory) in own.map(|memory| (image, memory)).into_iter().chain([depth]) {
                self.device.destroy_image(image, None);
                self.device.free_memory(memory, None);
            }
        }
    }

    /// The display's buffer `dmabuf`, as `target` says of one, as a canvas.
    fn canvas(&self, dmabuf: OwnedFd, size: u64, width: u32, height: u32, pitch: u32) -> Result<Canvas> {
        let device = &self.device;
        let extent = vk::Extent2D { width, height };
        let layouts = [vk::SubresourceLayout { row_pitch: pitch.into(), ..Default::default() }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(LINEAR)
            .plane_layouts(&layouts);
        let mut external =
            vk::ExternalMemoryImageCreateInfo::default().handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(FORMAT)
            .extent(extent.into())
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut explicit)
            .push_next(&mut external);
        // SAFETY: valid handles and structures, as in `open`; the descriptor is
        // the driver's once the import succeeded, and closed here otherwise.
        unsafe {
            let image = device.create_image(&info, None).map_err(failed("creating an image of a display buffer"))?;
            let needs = device.get_image_memory_requirements(image);
            if needs.size > size {
                return Err(format!("the GPU needs {} bytes for a display buffer of {size}", needs.size).into());
            }
            let mut imported = vk::MemoryFdPropertiesKHR::default();
            let dma_buf = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
            self.memory_fd
                .get_memory_fd_properties(dma_buf, dmabuf.as_raw_fd(), &mut imported)
                .map_err(failed("asking how a display buffer is imported"))?;
            let types = needs.memory_type_bits & imported.memory_type_bits;
            if types == 0 {
                return Err("the GPU lacks a memory type to import the display's buffers into".into());
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(dma_buf).fd(dmabuf.as_raw_fd());
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let allocation = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(types.trailing_zeros())
                .push_next(&mut import)
                .push_next(&mut dedicated);
            let memory = device.allocate_memory(&allocation, None).map_err(failed("importing a display buffer"))?;
            let _ = dmabuf.into_raw_fd();
            device.bind_image_memory(image, memory, 0).map_err(failed("binding a display buffer"))?;
            Ok(Canvas { own: Some(memory), ..self.canvas_on(image, extent)? })
        }
    }

    /// `image`, of `extent` and the `format`, which is another's, to draw into, with a new depth buffer.
    ///
    /// # Safety
    /// `image` is of `device`, and bound to memory.
    unsafe fn canvas_on(&self, image: vk::Image, extent: vk::Extent2D) -> Result<Canvas> {
        let device = &self.device;
        // SAFETY: as in `open`.
        unsafe {
            // Its own, in memory that is the GPU's: no lazily allocated memory, which
            // an image only of the render pass could have, as it is no transient
            // attachment.
            let usage = vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
            let depth = local(device, &self.memory, self.depth_format, extent.into(), 1, usage)
                .map_err(failed("a depth buffer"))?;
            let views = [view(device, image, self.format, COLOR)?, view(device, depth.0, self.depth_format, DEPTH)?];
            let framebuffer = vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&views)
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            let framebuffer =
                device.create_framebuffer(&framebuffer, None).map_err(failed("creating a framebuffer"))?;
            Ok(Canvas { image, own: None, extent, views, depth, framebuffer })
        }
    }

    /// What a frame needs to be drawn on `canvas`, and signals a semaphore as `shown` says.
    ///
    /// # Safety
    /// `canvas` is of `device`, and `shown` valid.
    unsafe fn target_on(&self, canvas: Canvas, shown: &vk::SemaphoreCreateInfo) -> Result<Target> {
        let device = &self.device;
        // SAFETY: as in `open`.
        unsafe {
            let commands = vk::CommandBufferAllocateInfo::default().command_pool(self.commands).command_buffer_count(1);
            let commands =
                device.allocate_command_buffers(&commands).map_err(failed("allocating a command buffer"))?[0];
            let drawn = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            let drawn = device.create_fence(&drawn, None).map_err(failed("creating a fence"))?;
            let shown = device.create_semaphore(shown, None).map_err(failed("creating a semaphore"))?;
            let (size, usage) = (PLACES_AT + size_of::<[Place; PLACES]>(), vk::BufferUsageFlags::VERTEX_BUFFER);
            let (buffer, memory, at) = mapped(device, &self.memory, size, usage)?;
            // Mapped until its memory is freed, with the target, and aligned to at least
            // 64 bytes; the vertices after the boxes, and the places after these, aligned to
            // theirs. Any bytes in it are boxes, vertices or places.
            let boxes = slice::from_raw_parts_mut(at.cast::<Instance>(), MAX_BOXES);
            let vertices = slice::from_raw_parts_mut(at.add(VERTICES_AT).cast::<Vertex>(), MAX_VERTICES);
            let places = slice::from_raw_parts_mut(at.add(PLACES_AT).cast::<Place>(), PLACES);
            let used = Used {
                device: device.clone(),
                drawn,
                pictures: Vec::new(),
                world: None,
                copies: false,
                copied: Vec::new(),
            };
            Ok(Target { canvas, behind: None, buffer, memory, boxes, vertices, places, commands, drawn, shown, used })
        }
    }

    /// Draws `scene` into `target` once its last frame is drawn, waiting at most
    /// `TIMEOUT` for that: of its boxes those `Scene::instances` gives, and of its
    /// quads at most `MAX_VERTICES`' worth, for each of `Scene::eyes` on its part of
    /// the target, with the `world`, if any, behind them: on the canvas that the target was
    /// given for one (`apart`), or else in the frame itself. As long as it is not all there, a part of
    /// it is copied instead. Returns the frame submitted, or none if it is drawn already.
    pub fn draw(&self, target: &mut Target, scene: &Scene, world: Option<&Arc<World>>) -> Result<Option<Frame>> {
        // SAFETY: valid handles and structures, as in `open`.
        unsafe {
            // Handed to the display, which reads them as they are: their contents are kept.
            self.record(target, scene, world, vk::ImageLayout::GENERAL, vk::QUEUE_FAMILY_FOREIGN_EXT)?;
            // On the clock the kernel notes a sync file's signal by.
            let submitted = clock(ClockId::Monotonic);
            self.submit(target, &[])?;
            let sync_file = vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(target.shown)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
            // It leaves the semaphore unsignalled, for the next frame; -1 if signalled.
            let fd = self.semaphore_fd.get_semaphore_fd(&sync_file).map_err(failed("exporting a frame's sync file"))?;
            let copies = target.used.copies;
            Ok((fd >= 0).then(|| Frame { submitted, copies, sync_file: OwnedFd::from_raw_fd(fd) }))
        }
    }

    /// Submits the frame recorded for `target`, to be drawn once each of `free` is signalled.
    ///
    /// # Safety
    /// `free` are of `device`, and each is to be signalled.
    unsafe fn submit(&self, target: &mut Target, free: &[vk::Semaphore]) -> Result<()> {
        let (buffers, shown) = ([target.commands], [target.shown]);
        let stages = vec![vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT; free.len()];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(free)
            .wait_dst_stage_mask(&stages)
            .command_buffers(&buffers)
            .signal_semaphores(&shown);
        // SAFETY: as in `open`.
        unsafe { self.device.queue_submit(self.queue, &[submit], target.drawn) }
            .map_err(failed("submitting a frame"))?;
        let Used { pictures, world, copied, .. } = &mut target.used;
        copied.extend(pictures.iter().filter_map(|picture| picture.submitted()));
        copied.extend(world.iter().flat_map(|world| world.submitted()));
        Ok(())
    }

    /// Has the pictures of `scene` and of the `world` read that are not, and records in `commands` that a part of what
    /// is not copied yet is: of the `world`, then of what was read, first of what was read first. The frame
    /// uses them from now on.
    ///
    /// # Safety
    /// `commands` are being recorded outside a render pass, and submitted before any others that use
    /// those pictures or the world, and `used` is kept until they are done.
    unsafe fn bring(&self, commands: vk::CommandBuffer, scene: &Scene, world: Option<&Arc<World>>, used: &mut Used) {
        let mut most = PART;
        // First, as it comes once, in half a second: apps could go on sending pictures for ever.
        if let Some(world) = world {
            // SAFETY: as the caller ensures.
            unsafe { world.copy(commands, &mut most) };
            used.world = Some(world.clone());
        }
        // Those on things have their turn as one more panel's.
        let on_things = world.map(|world| world.pictures()).unwrap_or_default();
        let all = scene.pictures().chain(on_things.iter().filter_map(|on| Some((PANELS, on.picture.as_ref()?))));
        // Once each, in however many places.
        let mut seen = HashSet::new();
        let mut pictures: Vec<_> = all.filter(|(_, picture)| seen.insert(Arc::as_ptr(picture))).collect();
        pictures.sort_by_cached_key(|(_, picture)| picture.since());
        for (panel, picture) in pictures {
            self.reader.read(panel, picture);
            // SAFETY: as the caller ensures.
            unsafe { picture.copy(commands, &mut most) };
            used.pictures.push(picture.clone());
        }
        used.copies = most < PART;
    }

    /// Records `scene`, as `draw` says, for `target`, once its last frame is drawn, with the
    /// `world`, if any, behind it; and then hands each image over in the `layout` that the
    /// queues of `family` read it in.
    ///
    /// # Safety
    /// The device has that layout, and that family.
    unsafe fn record(
        &self,
        target: &mut Target,
        scene: &Scene,
        world: Option<&Arc<World>>,
        layout: vk::ImageLayout,
        family: u32,
    ) -> Result<()> {
        let (device, commands, extent) = (&self.device, target.commands, target.canvas.extent);
        let eyes = scene.eyes([extent.width, extent.height]);
        // SAFETY: valid handles and structures, as in `open`; the command buffer,
        // the image and the buffer are not in use once the fence of their last frame
        // signalled; the push constants are floats only.
        unsafe {
            wait(device, target.drawn)?;
            target.used.done(&self.reader);
            device.reset_fences(&[target.drawn]).map_err(failed("resetting a fence"))?;
            device
                .reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())
                .map_err(failed("resetting a command buffer"))?;
            let once = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            device.begin_command_buffer(commands, &once).map_err(failed("recording a frame"))?;
            self.bring(commands, scene, world, &mut target.used);
            let world = world.filter(|world| world.is_there());
            let screen = world.and_then(|world| world.places(scene.time, scene.leans, &eyes, target.places));
            let begin = |canvas: &Canvas, background| {
                // The background, and the depth of nothing: 0, as far as can be.
                let clear = [
                    vk::ClearValue { color: vk::ClearColorValue { float32: background } },
                    vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } },
                ];
                let pass = vk::RenderPassBeginInfo::default()
                    .render_pass(self.render_pass)
                    .framebuffer(canvas.framebuffer)
                    .render_area(canvas.extent.into())
                    .clear_values(&clear);
                device.cmd_begin_render_pass(commands, &pass, vk::SubpassContents::INLINE);
            };
            let hand_over = |canvas: &Canvas| {
                device.cmd_end_render_pass(commands);
                let release = vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .new_layout(layout)
                    .src_queue_family_index(self.family)
                    .dst_queue_family_index(family)
                    .image(canvas.image)
                    .subresource_range(COLOR);
                device.cmd_pipeline_barrier(
                    commands,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[release],
                );
            };
            // Each eye's part of the screen, its whole height, on a canvas as large or smaller. What is drawn
            // `over` all else is before each box, however near that is.
            let view_over = |eye: &Eye, on: &Canvas, over: bool| {
                let [x, width] = [eye.x, eye.width].map(|across| across * on.extent.width / extent.width);
                let on = vk::Extent2D { width, ..on.extent };
                let (x, width, height) = (x as f32, width as f32, on.height as f32);
                let min_depth = if over { 1.0 } else { 0.0 };
                let viewport = vk::Viewport { x, width, height, min_depth, max_depth: 1.0, ..Default::default() };
                device.cmd_set_viewport(commands, 0, &[viewport]);
                let offset = vk::Offset2D { x: x as i32, y: 0 };
                device.cmd_set_scissor(commands, 0, &[vk::Rect2D { offset, extent: on }]);
            };
            let view = |eye: &Eye, on: &Canvas| view_over(eye, on, false);
            let places = (target.buffer, PLACES_AT as u64);
            // However near a thing of the world is, it is behind the panels.
            let clear_depth = |of: vk::Rect2D| {
                let depth = vk::ClearAttachment::default().aspect_mask(vk::ImageAspectFlags::DEPTH);
                let of = vk::ClearRect { rect: of, base_array_layer: 0, layer_count: 1 };
                device.cmd_clear_attachments(commands, &[depth], &[of]);
            };
            // The background, or the world: where that has nothing, below the sky, is haze.
            let begin_behind = |on: &Canvas, apart: bool| {
                let [r, g, b] = HORIZON;
                begin(on, if world.is_some() { [r, g, b, 1.0] } else { scene.background });
                if let Some(world) = world {
                    for eye in &eyes {
                        view(eye, on);
                        world.record(commands, eye, scene.time, places, apart);
                    }
                }
            };
            if let Some((behind, alone)) = &mut target.behind {
                // The background alone stays as it was drawn.
                if world.is_some() || *alone != Some(scene.background) {
                    world.into_iter().for_each(|world| world.looks(&eyes));
                    begin_behind(behind, true);
                    hand_over(behind);
                    *alone = world.is_none().then_some(scene.background);
                }
                begin(&target.canvas, [0.0; 4]);
                if let Some(world) = world {
                    for eye in &eyes {
                        view(eye, &target.canvas);
                        let on = world.record_sharp(commands, eye, scene.time, places, extent.height);
                        on.into_iter().for_each(clear_depth);
                    }
                }
            } else {
                begin_behind(&target.canvas, false);
                if world.is_some() {
                    clear_depth(extent.into());
                }
            }
            let graphics = vk::PipelineBindPoint::GRAPHICS;
            // The boxes: each copied into the buffer once a frame, then the cube drawn
            // once for each eye, an instance for each, through the eye's world clip.
            let mut instances = 0;
            for (copy, instance) in target.boxes.iter_mut().zip(scene.instances()) {
                *copy = instance;
                instances += 1;
            }
            if instances > 0 {
                device.cmd_bind_pipeline(commands, graphics, self.boxes.handle);
                self.cube.bind(commands);
                device.cmd_bind_vertex_buffers(commands, 1, &[target.buffer], &[0]);
                for eye in &eyes {
                    view(eye, &target.canvas);
                    device.cmd_push_constants(commands, self.boxes.layout, STAGES, 0, bytes(&eye.world));
                    device.cmd_draw_indexed(commands, self.cube.indices, instances, 0, 0, 0);
                }
            }
            // Then the quads: each run's after the last's, drawn over them, as many as
            // fit, its parts copied in turn, the vertices' one copy in a frame; then
            // drawn for each eye, each run by its pipeline through its clip. Those of the
            // view on a screen in the world come first, under all others, and in one run, as
            // one pipeline draws them all: each run takes the driver some time.
            let (mut end, mut runs) = (0, Vec::new());
            let behind = screen.iter().map(|screen| {
                let runs = scene::runs(&[screen.levels()], scene.time, scene.steady);
                let parts = runs.into_iter().flat_map(|run| run.parts).collect();
                (Some(screen), Run { kind: Kind::Ink, on_head: false, over_boxes: false, parts })
            });
            for (screen, Run { kind, on_head, over_boxes, parts }) in
                behind.chain(scene.runs().into_iter().map(|run| (None, run)))
            {
                let first = end;
                for part in parts {
                    let part = &part[..part.len().min(MAX_VERTICES - end)];
                    target.vertices[end..][..part.len()].copy_from_slice(part);
                    end += part.len();
                }
                if end > first {
                    runs.push((screen, kind, [on_head, over_boxes], first as u32, (end - first) as u32));
                }
            }
            device.cmd_bind_vertex_buffers(commands, 0, &[target.buffer], &[VERTICES_AT as u64]);
            let mut bound = None;
            for eye in &eyes {
                view(eye, &target.canvas);
                let mut over = false;
                for &(screen, kind, [on_head, over_boxes], first, count) in &runs {
                    if mem::replace(&mut over, over_boxes) != over_boxes {
                        view_over(eye, &target.canvas, over);
                    }
                    let clip = if on_head { eye.on_head } else { eye.world };
                    let told = Told { clip, ..Told::default() };
                    let (pipeline, set, told) = match (screen, kind) {
                        (Some(screen), _) => {
                            let Some(told) = screen.told(eye) else { continue };
                            (&self.on_screen, self.atlas.set, told)
                        }
                        (None, Kind::Solid) => (&self.opaque, self.atlas.set, told),
                        (None, Kind::Ink) => (&self.blended, self.atlas.set, told),
                        (None, Kind::Picture { picture, size, radius }) => {
                            let Some(set) = picture.set() else { continue };
                            (&self.pictured, set, Told { size, radius, ..told })
                        }
                    };
                    if bound.replace((pipeline.handle, set)) != Some((pipeline.handle, set)) {
                        device.cmd_bind_pipeline(commands, graphics, pipeline.handle);
                        device.cmd_bind_descriptor_sets(commands, graphics, pipeline.layout, 0, &[set], &[]);
                    }
                    device.cmd_push_constants(commands, pipeline.layout, STAGES, 0, bytes(&told));
                    device.cmd_draw(commands, count, 1, first, 0);
                }
            }
            hand_over(&target.canvas);
            device.end_command_buffer(commands).map_err(failed("recording a frame"))
        }
    }
}

/// A frame submitted to the GPU: when, on the monotonic clock, whether it copies a part of a picture
/// too, and the sync file that signals once it is drawn.
pub struct Frame {
    submitted: Duration,
    copies: bool,
    sync_file: OwnedFd,
}

impl Frame {
    /// How long the GPU took for it, from its submission until its sync file
    /// signalled, as the kernel noted; none before, or if reading it fails, which
    /// is logged once. None either if it copies, as what the kernel noted may be when
    /// the copy was done (`signalled_at`), long before the drawing.
    pub fn took(&self) -> Option<Duration> {
        if self.copies {
            return None;
        }
        let at = rusty_drm::signalled_at(&self.sync_file).inspect_err(|e| {
            static LOGGED: Once = Once::new();
            LOGGED.call_once(|| eprintln!("The GPU's time a frame is not known: reading a sync file failed: {e}"));
        });
        at.ok()?.and_then(|at| at.checked_sub(self.submitted))
    }
}

impl AsFd for Frame {
    /// Its sync file.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.sync_file.as_fd()
    }
}

/// The whole of a colour image, and of a depth image.
const COLOR: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};
const DEPTH: vk::ImageSubresourceRange =
    vk::ImageSubresourceRange { aspect_mask: vk::ImageAspectFlags::DEPTH, ..COLOR };

/// The bytes of `value`, as push constants take them.
///
/// # Safety
/// `T` has no padding: each of its bytes is set, as in floats only, in C's layout,
/// such as `Matrix`.
unsafe fn bytes<T>(value: &T) -> &[u8] {
    // SAFETY: as the caller ensures, and borrowed as long as `value`.
    unsafe { slice::from_raw_parts(ptr::from_ref(value).cast(), size_of::<T>()) }
}

/// Waits at most `TIMEOUT` for `fence`: past it the GPU counts as hung.
///
/// # Safety
/// `device` is valid, and `fence` its.
unsafe fn wait(device: &ash::Device, fence: vk::Fence) -> Result<()> {
    // SAFETY: as the caller ensures.
    match unsafe { device.wait_for_fences(&[fence], true, TIMEOUT.as_nanos() as u64) } {
        Err(vk::Result::TIMEOUT) => {
            Err(format!("the GPU did not finish its work within {} s: it hangs", TIMEOUT.as_secs()).into())
        }
        waited => waited.map_err(failed("waiting for the GPU")),
    }
}

/// The first of the memory types `types` that is `flags`.
fn memory_type(memory: &vk::PhysicalDeviceMemoryProperties, types: u32, flags: vk::MemoryPropertyFlags) -> Result<u32> {
    let mut kinds = memory.memory_types.iter().zip(0..memory.memory_type_count);
    let found = kinds.find(|(kind, index)| types & (1 << index) != 0 && kind.property_flags.contains(flags));
    found.map(|(_, index)| index).ok_or_else(|| format!("the GPU lacks memory of flags {:#x}", flags.as_raw()).into())
}

/// A buffer of `size` bytes for `usage`, in memory the CPU writes and the GPU reads
/// as written before each submission, and its memory, mapped at the address returned. Nothing is left
/// of it if that fails.
///
/// # Safety
/// `device` is valid, and `memory` its GPU's.
unsafe fn mapped(
    device: &ash::Device,
    memory: &vk::PhysicalDeviceMemoryProperties,
    size: usize,
    usage: vk::BufferUsageFlags,
) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8)> {
    let info = vk::BufferCreateInfo::default().size(size as u64).usage(usage);
    // SAFETY: as the caller ensures.
    unsafe {
        let buffer = device.create_buffer(&info, None).map_err(failed("creating a buffer"))?;
        let backed = || -> Result<_> {
            let needs = device.get_buffer_memory_requirements(buffer);
            let shared = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let shared = memory_type(memory, needs.memory_type_bits, shared)?;
            let allocation = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(shared);
            let memory = device.allocate_memory(&allocation, None).map_err(failed("allocating a buffer"))?;
            let bound = device.bind_buffer_memory(buffer, memory, 0);
            let at = bound.and_then(|()| device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()));
            let at =
                at.inspect_err(|_| device.free_memory(memory, None)).map_err(failed("binding or mapping a buffer"))?;
            Ok((buffer, memory, at.cast()))
        };
        backed().inspect_err(|_| device.destroy_buffer(buffer, None))
    }
}

/// A mesh of the corners `vertices` and the triangles `indices`.
///
/// # Safety
/// `device` is valid, and `memory` its GPU's; and `V` has no padding.
unsafe fn mesh<V: Copy>(
    device: &Arc<ash::Device>,
    memory: &vk::PhysicalDeviceMemoryProperties,
    vertices: &[V],
    indices: &[u16],
) -> Result<Mesh> {
    let indices_at = size_of_val(vertices);
    let usage = vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::INDEX_BUFFER;
    // SAFETY: as the caller ensures; mapped for as long as the memory is there, and aligned
    // to at least 64 bytes, and the indices, after floats, to theirs.
    unsafe {
        let (buffer, memory, at) = mapped(device, memory, indices_at + size_of_val(indices), usage)?;
        slice::from_raw_parts_mut(at.cast::<V>(), vertices.len()).copy_from_slice(vertices);
        slice::from_raw_parts_mut(at.add(indices_at).cast::<u16>(), indices.len()).copy_from_slice(indices);
        Ok(Mesh {
            device: device.clone(),
            buffer,
            memory,
            indices_at: indices_at as u64,
            indices: indices.len() as u32,
        })
    }
}

/// An image of `format`, `extent` and `usage`, in memory of its own that is the
/// GPU's, in the layout the GPU finds best, of so many `levels`; and that memory. Nothing is left of it
/// if that fails.
///
/// # Safety
/// `device` is valid, and `memory` its GPU's.
unsafe fn local(
    device: &ash::Device,
    memory: &vk::PhysicalDeviceMemoryProperties,
    format: vk::Format,
    extent: vk::Extent3D,
    levels: u32,
    usage: vk::ImageUsageFlags,
) -> Result<(vk::Image, vk::DeviceMemory)> {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(extent)
        .mip_levels(levels)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    // SAFETY: as the caller ensures.
    unsafe {
        let image = device.create_image(&info, None).map_err(failed("creating it"))?;
        let backed = || -> Result<_> {
            let needs = device.get_image_memory_requirements(image);
            let local = memory_type(memory, needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let allocation = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(local);
            let backing = device.allocate_memory(&allocation, None).map_err(failed("allocating it"))?;
            let bound = device.bind_image_memory(image, backing, 0);
            bound.inspect_err(|_| device.free_memory(backing, None)).map_err(failed("binding it"))?;
            Ok((image, backing))
        };
        backed().inspect_err(|_| device.destroy_image(image, None))
    }
}

/// A view of the whole of `image`, of `format`, as `range` says it.
///
/// # Safety
/// `device` is valid, and `image` its.
unsafe fn view(
    device: &ash::Device,
    image: vk::Image,
    format: vk::Format,
    range: vk::ImageSubresourceRange,
) -> Result<vk::ImageView> {
    let view = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(range);
    // SAFETY: as the caller ensures.
    unsafe { device.create_image_view(&view, None) }.map_err(failed("creating an image view"))
}

/// An image that a fragment shader samples, in memory of its own, and a view of it. Dropped, it is
/// destroyed: once nothing uses it.
struct Texture {
    device: Arc<ash::Device>,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// A buffer with the pixels of an image, and what of them is still to be copied there, in parts.
/// Dropped, it is destroyed: once no copy is under way.
struct Staging {
    device: Arc<ash::Device>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    image: vk::Image,
    levels: u32,
    /// Each with its bytes.
    parts: Vec<(vk::BufferImageCopy, u64)>,
    /// Whether a copy was submitted, and how many parts are recorded and not submitted.
    begun: bool,
    recorded: usize,
}

impl Staging {
    /// Records in `commands` that the next parts are copied, as many as there are in `most` bytes,
    /// which they take from those; after the last the image is ready to be sampled.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use the image.
    unsafe fn copy(&mut self, commands: vk::CommandBuffer, most: &mut u64) {
        use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};
        // The image's layout, and the access and stage that last used it or use it next.
        let unused = (Layout::UNDEFINED, Access::empty(), Stage::TOP_OF_PIPE);
        let copied = (Layout::TRANSFER_DST_OPTIMAL, Access::TRANSFER_WRITE, Stage::TRANSFER);
        let sampled = (Layout::SHADER_READ_ONLY_OPTIMAL, Access::SHADER_READ, Stage::FRAGMENT_SHADER);
        let barrier = |(old_layout, src_access_mask, from), (new_layout, dst_access_mask, to)| {
            let barrier = vk::ImageMemoryBarrier {
                src_access_mask,
                dst_access_mask,
                old_layout,
                new_layout,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: self.image,
                subresource_range: vk::ImageSubresourceRange { level_count: self.levels, ..COLOR },
                ..Default::default()
            };
            let none = vk::DependencyFlags::empty();
            // SAFETY: as the caller ensures.
            unsafe { self.device.cmd_pipeline_barrier(commands, from, to, none, &[], &[], &[barrier]) };
        };
        let mut next = Vec::new();
        while let Some(&(part, bytes)) = self.parts.get(next.len())
            && bytes <= *most
        {
            *most -= bytes;
            next.push(part);
        }
        self.recorded = next.len();
        if next.is_empty() {
            return;
        }
        if !self.begun {
            barrier(unused, copied);
        }
        // SAFETY: as the caller ensures.
        unsafe { self.device.cmd_copy_buffer_to_image(commands, self.buffer, self.image, copied.0, &next) };
        if self.recorded == self.parts.len() {
            barrier(copied, sampled);
        }
    }

    /// Told that the commands recorded last are submitted. Whether that was all: else, and if they never
    /// are, the parts that were not are recorded again.
    fn submitted(&mut self) -> bool {
        self.begun |= self.recorded > 0;
        self.parts.drain(..mem::take(&mut self.recorded));
        self.parts.is_empty()
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// A texture of `format`, `size` wide and high in the first of its `levels`, each of which has half
/// the size of the one before, with nothing in it yet; and those levels, to be copied there in parts
/// of at most `part` bytes, or of a row.
///
/// # Safety
/// `device` is valid, and `memory` its GPU's.
unsafe fn staged(
    device: &Arc<ash::Device>,
    memory: &vk::PhysicalDeviceMemoryProperties,
    format: vk::Format,
    [width, height]: [u32; 2],
    levels: &[&[u8]],
    part: u64,
) -> Result<(Texture, Staging)> {
    // How many bytes a texel has: but for the atlas, a picture has four channels.
    let texel = if format == ATLAS_FORMAT { 1 } else { 4 };
    let (mut size, mut parts) = (0, Vec::new());
    for (mip_level, level) in (0..).zip(levels) {
        let [width, height] = [width >> mip_level, height >> mip_level];
        let row = u64::from(width) * texel;
        if level.is_empty() || level.len() as u64 != u64::from(height) * row {
            let bytes = level.len();
            return Err(format!("a texture of {bytes} bytes, {width} by {height}: none, or not as many").into());
        }
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: COLOR.aspect_mask,
            mip_level,
            layer_count: 1,
            ..Default::default()
        };
        let rows = (part / row).clamp(1, height.into()) as u32;
        for y in (0..height).step_by(rows as usize) {
            let extent = vk::Extent3D { width, height: rows.min(height - y), depth: 1 };
            let from = vk::BufferImageCopy::default().buffer_offset(size + u64::from(y) * row);
            let to = from.image_subresource(layers).image_offset(vk::Offset3D { y: y as i32, ..Default::default() });
            parts.push((to.image_extent(extent), u64::from(extent.height) * row));
        }
        size += level.len() as u64;
    }
    let extent = vk::Extent3D { width, height, depth: 1 };
    let usage = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED;
    let count = levels.len() as u32;
    // SAFETY: as the caller ensures; the buffer is as large as all levels.
    unsafe {
        let (image, backing) = local(device, memory, format, extent, count, usage).map_err(failed("the texture"))?;
        let mut texture = Texture { device: device.clone(), image, memory: backing, view: vk::ImageView::null() };
        texture.view = view(device, image, format, vk::ImageSubresourceRange { level_count: count, ..COLOR })?;
        let (buffer, memory, at) = mapped(device, memory, size as usize, vk::BufferUsageFlags::TRANSFER_SRC)?;
        // Before what may fail, so that the buffer goes with it.
        let staging =
            Staging { device: device.clone(), buffer, memory, image, levels: count, parts, begun: false, recorded: 0 };
        let mut to = slice::from_raw_parts_mut(at, size as usize);
        for level in levels {
            to.split_off_mut(..level.len()).ok_or("a texture larger than it is")?.copy_from_slice(level);
        }
        Ok((texture, staging))
    }
}

/// A texture as `staged` says, with its levels in it: copied by a command buffer of `pool` on `queue`,
/// waited for.
///
/// # Safety
/// `device` is valid, `memory` its GPU's, and `queue` and `pool` its.
unsafe fn upload(
    device: &Arc<ash::Device>,
    memory: &vk::PhysicalDeviceMemoryProperties,
    queue: vk::Queue,
    pool: vk::CommandPool,
    format: vk::Format,
    size: [u32; 2],
    levels: &[&[u8]],
) -> Result<Texture> {
    // SAFETY: as the caller ensures; what is destroyed is not in use once the GPU's
    // work is waited for.
    unsafe {
        let (texture, mut staging) = staged(device, memory, format, size, levels, u64::MAX)?;
        let commands = vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1);
        let commands = device.allocate_command_buffers(&commands).map_err(failed("allocating a command buffer"))?;
        let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        device.begin_command_buffer(commands[0], &begin).map_err(failed("recording the texture's upload"))?;
        staging.copy(commands[0], &mut { u64::MAX });
        device.end_command_buffer(commands[0]).map_err(failed("recording the texture's upload"))?;
        let fence = device.create_fence(&vk::FenceCreateInfo::default(), None).map_err(failed("creating a fence"))?;
        let submit = vk::SubmitInfo::default().command_buffers(&commands);
        device.queue_submit(queue, &[submit], fence).map_err(failed("uploading the texture"))?;
        wait(device, fence)?;
        device.destroy_fence(fence, None);
        device.free_command_buffers(pool, &commands);
        Ok(texture)
    }
}

/// A sampler that filters a picture linearly, and between its levels, and past its edges goes on as
/// `address` says.
fn linear(address: vk::SamplerAddressMode) -> vk::SamplerCreateInfo<'static> {
    let linear = vk::SamplerCreateInfo::default().mag_filter(vk::Filter::LINEAR).min_filter(vk::Filter::LINEAR);
    let linear = linear.mipmap_mode(vk::SamplerMipmapMode::LINEAR).max_lod(vk::LOD_CLAMP_NONE);
    linear.address_mode_u(address).address_mode_v(address)
}

/// The layout of a fragment shader's descriptor set, as `quads.wgsl` and `world.wgsl` have it: so many
/// `images`, one a binding from 0 on, and at the next the `sampler` of them all; and that, which it needs.
///
/// # Safety
/// `device` is valid.
unsafe fn set_layout(
    device: &ash::Device,
    images: u32,
    sampler: &vk::SamplerCreateInfo,
) -> Result<(vk::DescriptorSetLayout, vk::Sampler)> {
    // SAFETY: as the caller ensures.
    unsafe {
        let samplers = [device.create_sampler(sampler, None).map_err(failed("creating the sampler"))?];
        let binding = |binding, of| {
            let binding = vk::DescriptorSetLayoutBinding::default().binding(binding).descriptor_type(of);
            binding.stage_flags(vk::ShaderStageFlags::FRAGMENT)
        };
        let image = |n| binding(n, vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(1);
        let mut bindings: Vec<_> = (0..images).map(image).collect();
        bindings.push(binding(images, vk::DescriptorType::SAMPLER).immutable_samplers(&samplers));
        let layout = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let layout = device.create_descriptor_set_layout(&layout, None);
        let layout = layout.inspect_err(|_| device.destroy_sampler(samplers[0], None));
        Ok((layout.map_err(failed("creating the set layout"))?, samplers[0]))
    }
}

/// Textures as a fragment shader's descriptor set, of a pool of its own. Dropped, they are destroyed:
/// once nothing uses them.
struct Images {
    textures: Vec<Texture>,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl Drop for Images {
    fn drop(&mut self) {
        let Some(Texture { device, .. }) = self.textures.first() else { return };
        // SAFETY: it is its own, and not in use.
        unsafe { device.destroy_descriptor_pool(self.pool, None) };
    }
}

/// `textures` as a set of `layout`, a `set_layout`, which has as many. Nothing is left of it if that
/// fails.
///
/// # Safety
/// `device` is valid, and the rest its.
unsafe fn images(device: &ash::Device, layout: vk::DescriptorSetLayout, textures: Vec<Texture>) -> Result<Images> {
    let (image, filter) = (vk::DescriptorType::SAMPLED_IMAGE, vk::DescriptorType::SAMPLER);
    let count = textures.len() as u32;
    let sizes =
        [(image, count), (filter, 1)].map(|(ty, descriptor_count)| vk::DescriptorPoolSize { ty, descriptor_count });
    let read = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
    let info = |of: &Texture| [vk::DescriptorImageInfo::default().image_view(of.view).image_layout(read)];
    let images: Vec<_> = textures.iter().map(info).collect();
    // SAFETY: as the caller ensures.
    unsafe {
        let pool = vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes);
        let pool = device.create_descriptor_pool(&pool, None).map_err(failed("creating the descriptor pool"))?;
        let layouts = [layout];
        let set = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        let set = device.allocate_descriptor_sets(&set).inspect_err(|_| device.destroy_descriptor_pool(pool, None));
        let set = set.map_err(failed("allocating the descriptor set"))?[0];
        let write = vk::WriteDescriptorSet::default().dst_set(set).descriptor_type(image);
        let writes: Vec<_> = (0..).zip(&images).map(|(n, image)| write.dst_binding(n).image_info(image)).collect();
        device.update_descriptor_sets(&writes, &[]);
        Ok(Images { textures, pool, set })
    }
}

/// Fails unless `physical` has `EXTENSIONS`, imports a linear XRGB8888 dma-buf it
/// can draw into and blend in, and exports a semaphore as a sync file.
///
/// # Safety
/// `physical` is a GPU of `instance`.
unsafe fn check(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Result<()> {
    // SAFETY: as the caller ensures.
    unsafe {
        let has =
            instance.enumerate_device_extension_properties(physical).map_err(failed("listing the GPU's extensions"))?;
        let missing: Vec<_> = EXTENSIONS
            .iter()
            .filter(|&&name| !has.iter().any(|e| e.extension_name_as_c_str() == Ok(name)))
            .map(|name| name.to_string_lossy())
            .collect();
        if !missing.is_empty() {
            return Err(format!("the GPU lacks {}", missing.join(", ")).into());
        }
        let mut modifier = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default().drm_format_modifier(LINEAR);
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(FORMAT)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .push_next(&mut modifier)
            .push_next(&mut external);
        let mut imported = vk::ExternalImageFormatProperties::default();
        let mut properties = vk::ImageFormatProperties2::default().push_next(&mut imported);
        let drawable = instance.get_physical_device_image_format_properties2(physical, &image, &mut properties);
        let features = imported.external_memory_properties.external_memory_features;
        if drawable.is_err() || !features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) {
            return Err("the GPU lacks drawing into a linear XRGB8888 dma-buf".into());
        }
        // The modifiers' features, counted, then listed.
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        instance.get_physical_device_format_properties2(
            physical,
            FORMAT,
            &mut vk::FormatProperties2::default().push_next(&mut list),
        );
        let mut modifiers = vec![Default::default(); list.drm_format_modifier_count as usize];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut modifiers);
        instance.get_physical_device_format_properties2(
            physical,
            FORMAT,
            &mut vk::FormatProperties2::default().push_next(&mut list),
        );
        let blended = vk::FormatFeatureFlags::COLOR_ATTACHMENT | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND;
        let linear = modifiers.iter().find(|modifier| modifier.drm_format_modifier == LINEAR);
        if !linear.is_some_and(|linear| linear.drm_format_modifier_tiling_features.contains(blended)) {
            return Err("the GPU lacks blending into a linear XRGB8888 image".into());
        }
        let sync_file = vk::PhysicalDeviceExternalSemaphoreInfo::default()
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let mut semaphore = vk::ExternalSemaphoreProperties::default();
        instance.get_physical_device_external_semaphore_properties(physical, &sync_file, &mut semaphore);
        if !semaphore.external_semaphore_features.contains(vk::ExternalSemaphoreFeatureFlags::EXPORTABLE) {
            return Err("the GPU lacks sync files of its semaphores".into());
        }
        Ok(())
    }
}

/// The format of the depth buffers that `physical` draws with: floats, or else 24 bits, as Vulkan has
/// every GPU draw with one of the two. As the depth is the nearest over the distance, they tell apart
/// less than a tenth of a millimetre at 10 m, where 16 bits would tell 15 mm.
///
/// # Safety
/// `physical` is a GPU of `instance`.
unsafe fn depth_format(instance: &ash::Instance, physical: vk::PhysicalDevice) -> vk::Format {
    let floats = vk::Format::D32_SFLOAT;
    // SAFETY: as the caller ensures.
    let has = unsafe { instance.get_physical_device_format_properties(physical, floats) }.optimal_tiling_features;
    let draws = has.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT);
    if draws { floats } else { vk::Format::X8_D24_UNORM_PACK32 }
}

/// One subpass that clears the image and its depth buffer and draws into them,
/// which leaves the image a colour attachment. The depth, in the format given, is not kept.
///
/// # Safety
/// `device` is valid.
unsafe fn render_pass(device: &ash::Device, format: vk::Format, depth_format: vk::Format) -> Result<vk::RenderPass> {
    use vk::{
        AccessFlags as Access, AttachmentLoadOp as Load, AttachmentStoreOp as Store, PipelineStageFlags as Stage,
    };
    let depth_layout = vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL;
    let attachments = [
        vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(Load::CLEAR)
            .store_op(Store::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
        vk::AttachmentDescription::default()
            .format(depth_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(Load::CLEAR)
            .store_op(Store::DONT_CARE)
            .stencil_load_op(Load::DONT_CARE)
            .stencil_store_op(Store::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(depth_layout),
    ];
    let color = [vk::AttachmentReference { attachment: 0, layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL }];
    let depth = vk::AttachmentReference { attachment: 1, layout: depth_layout };
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color)
        .depth_stencil_attachment(&depth)];
    // The clears, the blending that reads what is drawn and the depth tests wait for
    // the images' last use, as it starts.
    let tests = Stage::EARLY_FRAGMENT_TESTS | Stage::LATE_FRAGMENT_TESTS;
    let dependencies = [vk::SubpassDependency::default()
        .src_subpass(vk::SUBPASS_EXTERNAL)
        .src_stage_mask(Stage::COLOR_ATTACHMENT_OUTPUT | tests)
        .dst_stage_mask(Stage::COLOR_ATTACHMENT_OUTPUT | tests)
        .src_access_mask(Access::DEPTH_STENCIL_ATTACHMENT_WRITE)
        .dst_access_mask(
            Access::COLOR_ATTACHMENT_READ
                | Access::COLOR_ATTACHMENT_WRITE
                | Access::DEPTH_STENCIL_ATTACHMENT_READ
                | Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
        )];
    let info =
        vk::RenderPassCreateInfo::default().attachments(&attachments).subpasses(&subpasses).dependencies(&dependencies);
    // SAFETY: as the caller ensures.
    unsafe { device.create_render_pass(&info, None) }.map_err(failed("creating the render pass"))
}

/// What a pipeline draws, and how.
struct Draws<'a> {
    /// Its shaders, and how many bytes of push constants they have.
    vertex: Shader,
    fragment: Shader,
    constants: usize,
    /// The layouts of its descriptor sets.
    sets: &'a [vk::DescriptorSetLayout],
    /// Its vertex buffers, in order: the vertex shader's inputs, at its locations
    /// from 0 on.
    bindings: &'a [Binding<'a>],
    /// Closed: culled where it faces away, and writing its depth. Else only tested
    /// against the depth.
    closed: bool,
    /// Blended by straight alpha over what is drawn, rather than drawn opaque.
    blended: bool,
}

/// The records of a vertex buffer: their size, whether one is read for each vertex
/// or for each instance, and the format and offset in them of each attribute.
struct Binding<'a> {
    stride: usize,
    rate: vk::VertexInputRate,
    attributes: &'a [(vk::Format, usize)],
}

/// A shader the driver has loaded, until this is dropped.
struct Loaded<'a> {
    device: &'a ash::Device,
    module: vk::ShaderModule,
}

impl<'a> Loaded<'a> {
    /// # Safety
    /// `device` is valid.
    unsafe fn new(device: &'a ash::Device, shader: Shader) -> Result<Loaded<'a>> {
        let code = ash::util::read_spv(&mut Cursor::new(shader.code)).map_err(failed("reading a shader"))?;
        let info = vk::ShaderModuleCreateInfo::default().code(&code);
        // SAFETY: as the caller ensures; the module is the build script's SPIR-V.
        let module = unsafe { device.create_shader_module(&info, None) }.map_err(failed("loading a shader"))?;
        Ok(Loaded { device, module })
    }

    /// It as a stage of a pipeline.
    fn stage(&self, stage: vk::ShaderStageFlags) -> vk::PipelineShaderStageCreateInfo<'_> {
        vk::PipelineShaderStageCreateInfo::default().stage(stage).module(self.module).name(c"main")
    }
}

impl Drop for Loaded<'_> {
    fn drop(&mut self) {
        // SAFETY: its device is valid, and a pipeline is made of it by now.
        unsafe { self.device.destroy_shader_module(self.module, None) };
    }
}

/// The pipeline that draws as `draws` says, and its layout, in triangles, nearer
/// over farther as the depth is greater, with the viewport set at each frame.
///
/// # Safety
/// `device` is valid, and `render_pass` and the layouts of `draws` its.
unsafe fn pipeline(device: &ash::Device, render_pass: vk::RenderPass, draws: &Draws) -> Result<Pipeline> {
    let &Draws { vertex, fragment, constants, sets, bindings: of, closed, blended } = draws;
    let constants = [vk::PushConstantRange::default().stage_flags(STAGES).size(constants as u32)];
    let layout = vk::PipelineLayoutCreateInfo::default().set_layouts(sets).push_constant_ranges(&constants);
    let (mut bindings, mut attributes) = (Vec::new(), Vec::new());
    for (binding, &Binding { stride, rate, attributes: held }) in (0..).zip(of) {
        bindings.push(vk::VertexInputBindingDescription { binding, stride: stride as u32, input_rate: rate });
        for &(format, offset) in held {
            let location = attributes.len() as u32;
            attributes.push(vk::VertexInputAttributeDescription { location, binding, format, offset: offset as u32 });
        }
    }
    // SAFETY: as the caller ensures.
    unsafe {
        let loaded = [Loaded::new(device, vertex)?, Loaded::new(device, fragment)?];
        let stages = [loaded[0].stage(vk::ShaderStageFlags::VERTEX), loaded[1].stage(vk::ShaderStageFlags::FRAGMENT)];
        let layout = device.create_pipeline_layout(&layout, None).map_err(failed("creating the pipeline layout"))?;
        let vertices = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attributes);
        let assembly =
            vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        // A triangle faces the eye whose corners go counter-clockwise on the screen.
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(if closed { vk::CullModeFlags::BACK } else { vk::CullModeFlags::NONE })
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let samples =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(closed)
            .depth_compare_op(vk::CompareOp::GREATER);
        // Over what is drawn behind, by the alpha drawn.
        let blend = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(blended)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertices)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .render_pass(render_pass);
        let made = device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None);
        let made = made.inspect_err(|_| device.destroy_pipeline_layout(layout, None));
        let of = [vertex.name, fragment.name].join(" and ");
        let pipelines = made.map_err(|(_, result)| format!("creating the pipeline of {of}: {result}"))?;
        Ok(Pipeline { layout, handle: pipelines[0] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glasses::Quat;
    use panels::Role;
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        mm::{MapFlags, ProtFlags, mmap},
    };
    use s4_conduit::s4_protocol::{Document, Route};
    use std::{env, fs};

    use spatial::{Cuboid, VIEW_BOXES};

    use crate::scene::{
        Level, Marks, PANELS, Shown, VIEWPORT,
        tests::{cuboid, placed},
    };
    use crate::voice::tests::markers;

    mod logo;
    mod pictures;
    mod sent;
    mod world;

    /// The light, and the ambient light, as `boxes.wgsl` has them, which lights by
    /// a wrapped Lambert.
    const LIGHT: [f32; 3] = [0.36, 0.8, 0.48];
    const AMBIENT: f32 = 0.3;

    type Panels = [Option<Shown>; PANELS];

    /// A dumb buffer of `card`, `width` by `height` pixels; and the red, green, blue and alpha
    /// of its pixel at x and y, from the blue first of ARGB8888, read through a mapping of it
    /// as the GPU last left it.
    fn dumb(card: &OwnedFd, width: u32, height: u32) -> (OwnedFd, rusty_drm::Dumb, impl Fn(u32, u32) -> [u8; 4]) {
        let dumb = rusty_drm::create_dumb(card, width, height).unwrap();
        let dmabuf = rusty_drm::export(card, dumb.handle).unwrap();
        let (size, pitch) = (dumb.size as usize, dumb.pitch);
        // SAFETY: a shared mapping of the buffer, never unmapped.
        let map = unsafe { mmap(ptr::null_mut(), size, ProtFlags::READ, MapFlags::SHARED, &dmabuf, 0) }.unwrap();
        let pixel = move |x: u32, y: u32| {
            let at = (y * pitch + x * 4) as usize;
            assert!(at + 4 <= size);
            // SAFETY: within the mapping, read once the GPU is done with the buffer.
            [2, 1, 0, 3].map(|byte| unsafe { map.cast::<u8>().add(at + byte).read_volatile() })
        };
        (dmabuf, dumb, pixel)
    }

    /// Such a buffer as a target of `gpu`, and its pixels without the alpha.
    fn buffer(card: &OwnedFd, gpu: &Gpu, width: u32, height: u32) -> (Target, impl Fn(u32, u32) -> [u8; 3]) {
        let (dmabuf, dumb, pixel) = dumb(card, width, height);
        let target = gpu.target(dmabuf, dumb.size, width, height, dumb.pitch).unwrap();
        (target, move |x, y| std::array::from_fn(|channel| pixel(x, y)[channel]))
    }

    /// Waits for the frame `Gpu::draw` gave, if any, to be drawn, and returns how
    /// long the GPU took for it: some time, no longer than since it was submitted, or
    /// unknown if it copies.
    fn drawn(frame: Option<Frame>) -> Option<Duration> {
        let frame = frame?;
        let timeout = Timespec::try_from(TIMEOUT).unwrap();
        let polled = poll(&mut [PollFd::new(&frame, PollFlags::IN)], Some(&timeout)).unwrap();
        assert_eq!(polled, 1, "not drawn in time");
        let took = frame.took();
        assert_eq!(took.is_none(), frame.copies);
        let since = clock(ClockId::Monotonic) - frame.submitted;
        assert!(took.is_none_or(|took| took > Duration::ZERO && took <= since), "{took:?}");
        took
    }

    /// The host's first card, and its GPU, through the driver in
    /// `QDOS_VULKAN_DRIVER`.
    fn open() -> (OwnedFd, Gpu) {
        let driver = env::var_os("QDOS_VULKAN_DRIVER").expect("the host's Vulkan driver in QDOS_VULKAN_DRIVER");
        let cards = fs::read_dir("/dev/dri").unwrap().flatten().map(|entry| entry.path());
        let card = cards.filter(|path| path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card"))).min();
        let card = rusty_drm::open(card.expect("a card")).unwrap();
        (card, Gpu::open(Path::new(&driver), &panels::ATLAS).unwrap())
    }

    /// The colour of the background, as a display buffer has it.
    const DARK: [u8; 3] = [5, 5, 20];
    /// The colours of the first panel and the second as `plain` has them.
    const PLAIN: [[u8; 3]; 2] = [[150; 3], [180, 40, 80]];

    /// The first two panels, each of its one colour from edge to edge, and near the top
    /// left of the first, a word in black.
    fn plain() -> Panels {
        let side = [VIEWPORT.pixel_width, VIEWPORT.pixel_height].map(|side| side as f32);
        let mut panels = Panels::default();
        for (panel, [r, g, b]) in PLAIN.into_iter().enumerate() {
            let color = [r, g, b, 255];
            let ground = panels::Quad::new([[0.0; 2], side], panels::SOLID, color);
            let word: Vec<_> = panels::quads("qdos", 48.0, [48.0; 2], [0, 0, 0, 255]).collect();
            let ink = if panel == 0 { placed(panel, &word) } else { Vec::new() };
            let levels = [Level { solid: placed(panel, &[ground]), ink, ..Level::default() }].into();
            panels[panel] = Some(Shown { levels, ..Shown::default() });
        }
        panels
    }

    /// The scene of what is `shown` through the Air 2 Pro's optics, by both eyes side by
    /// side on a screen of the size `stereo`, if any, with the views' boxes, and
    /// `boxes`.
    fn scene<'a>(
        orientation: Quat,
        stereo: Option<[u32; 2]>,
        shown: &'a Panels,
        boxes: &'a [&'a [Cuboid]],
    ) -> Scene<'a> {
        let mut scene = Scene::new(Duration::ZERO, orientation, glasses::MODELS[0].fov, stereo, shown);
        scene.boxes.extend(boxes);
        scene
    }

    /// Where on a screen `height` pixels high, from its top left, `eye` sees `at`.
    fn screen(eye: &Eye, height: u32, at: [f32; 3]) -> [f32; 2] {
        let clip = &eye.world;
        let [x, y, _, w] = std::array::from_fn(|row| (0..3).map(|i| clip[i][row] * at[i]).sum::<f32>() + clip[3][row]);
        [eye.x as f32 + (x / w + 1.0) / 2.0 * eye.width as f32, (1.0 - y / w) / 2.0 * height as f32]
    }

    fn near([r, g, b]: [u8; 3], [er, eg, eb]: [u8; 3]) -> bool {
        [r.abs_diff(er), g.abs_diff(eg), b.abs_diff(eb)].iter().all(|&d| d <= 2)
    }

    /// A thin skin shows whole on what it lies on: 6 m away a box hides all of one that is 2 mm
    /// within it, askew to the eye. With 16 bits of depth that one shows through in stripes.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn a_box_hides_one_just_within_it() {
        let (card, gpu) = open();
        let (width, height) = (640, 480);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let turn = Quat::from_rotation_vector([0.3, 0.4, 0.0]);
        let [within, skin] = [(1.0, [0, 200, 0]), (1.004, [200, 0, 0])]
            .map(|(size, rgb)| cuboid([0.0, 0.0, -6.0], turn, [size; 3], rgb));
        let frame = gpu.draw(&mut target, &scene(Quat::IDENTITY, None, &Panels::default(), &[&[within, skin]]), None);
        drawn(frame.unwrap());
        let shown = |color: usize| {
            let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            pixels.filter(|&(x, y)| pixel(x, y)[color] > pixel(x, y)[1 - color].saturating_add(40)).count()
        };
        assert!(shown(0) > 5_000 && shown(1) == 0, "{} of the skin, {} within", shown(0), shown(1));
    }

    /// The menu shows whole, before a box that is nearer; and what is on a panel does not.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn the_menu_is_before_boxes() {
        let (card, gpu) = open();
        let (width, height) = (640, 480);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let (plain, nothing, green) = (plain(), Panels::default(), [0, 200, 0]);
        let near_box = [cuboid([0.0, 0.0, -1.0], Quat::IDENTITY, [0.5; 3], green)];
        let (menu, boxes) = (&plain[0].as_ref().unwrap().levels, [&near_box[..]]);
        for (menu, shown, is_box) in [(&menu[..], &nothing, false), (&[], &plain, true)] {
            let scene = Scene { menu, ..scene(Quat::IDENTITY, None, shown, &boxes) };
            drawn(gpu.draw(&mut target, &scene, None).unwrap());
            let seen = pixel(width / 2, height / 2 + 40);
            assert!(near(seen, PLAIN[0]) != is_box, "{is_box}: {seen:?}");
        }
    }

    /// The strokes of a strong text are heavier, by about half: eight stems light up as much more.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn a_strong_text_is_heavier() {
        use s4_conduit::s4_rui::{TextVariant, View, view};
        let (card, gpu) = open();
        let (width, height) = (1280, 960);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let mut light = |text: s4_conduit::s4_rui::Node<()>| {
            let root = Box::new(View::new(view::column().child(text)).into_protocol());
            let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
            let view = panels::Layout::new(&document, VIEWPORT).draw(&mut panels::Kept::default());
            let levels = view.levels().iter().map(|level| Level::new(0.into(), VIEWPORT, level)).collect();
            let mut shown = Panels::default();
            shown[0] = Some(Shown { levels, ..Shown::default() });
            drawn(gpu.draw(&mut target, &scene(Quat::IDENTITY, None, &shown, &[]), None).unwrap());
            (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| f64::from(pixel(x, y)[1]))
                .sum::<f64>()
        };
        let [none, regular, strong] =
            [view::text(""), view::text("llllllll"), view::text("llllllll").variant(TextVariant::Strong)]
                .map(&mut light);
        let heavier = (strong - none) / (regular - none);
        assert!((1.3..1.7).contains(&heavier), "{heavier}");
    }

    /// The scene seen ahead through the Air 2 Pro's optics drawn into a dumb buffer of
    /// the host's first card, read back through its dma-buf: the background in the
    /// corners, and with no view all round the reticle; a panel, grey, and its word, its d
    /// upright and not mirrored. Then turned, then with an app's view, then with a box before
    /// the panel, one behind it, an app's view with a box in its volume, and the most boxes
    /// a frame draws. The GPU's time is known of some of these frames.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn the_scene_is_drawn_into_a_display_buffer() {
        let (card, gpu) = open();
        let (width, height) = (640, 480);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let plain = plain();
        // The frames the GPU's time is known of.
        let mut timed = 0;
        let mut draw = |orientation, shown: &Panels, boxes: &[&[Cuboid]]| {
            let frame = gpu.draw(&mut target, &scene(orientation, None, shown, boxes), None).unwrap();
            timed += usize::from(drawn(frame).is_some());
        };
        let (middle, row) = (width / 2, height / 2);
        draw(Quat::IDENTITY, &Panels::default(), &[]);
        for (x, y) in [(0, 0), (width - 1, height - 1), (middle, row + 100), (middle + 200, row)] {
            assert!(near(pixel(x, y), DARK), "with no view, {:?} at {x} {y}", pixel(x, y));
        }
        draw(Quat::IDENTITY, &plain, &[]);
        assert!(near(pixel(0, 0), DARK), "background {:?}", pixel(0, 0));
        // The panel reaches 151 pixels down.
        assert!(near(pixel(middle, row + 100), PLAIN[0]), "the first panel {:?}", pixel(middle, row + 100));
        let beside = pixel(middle + 200, row);
        // The word's d, its second glyph, over the panel, where the world's clip puts its
        // quad: from its top left (its last corner) to its bottom right (its second).
        let ahead = scene(Quat::IDENTITY, None, &plain, &[]);
        let eyes = ahead.eyes([width, height]);
        let [eye] = &eyes[..] else { panic!("{eyes:?}") };
        let [Level { solid: first, ink, .. }] = ahead.world[0] else { panic!("{:?}", ahead.world[0]) };
        let d = ink.chunks(6).nth(1).unwrap();
        let screen = |at| screen(eye, height, at);
        let ([left, top], [right, bottom]) = (screen(d[5].at), screen(d[1].at));
        // Its quad set at 1 px an em, the baseline at 0: where a point in ems from
        // the pen on the baseline is drawn.
        let quad = panels::quads("d", 1.0, [0.0, -panels::ASCENDER], [0; 4]).next().unwrap();
        let [[from_x, from_y], [to_x, to_y]] = quad.rect;
        let at = |[x, y]: [f32; 2]| {
            let x = left + (x - from_x) / (to_x - from_x) * (right - left);
            [x as u32, (top + (y - from_y) / (to_y - from_y) * (bottom - top)) as u32]
        };
        // How much the text covers of each pixel along a row of it, `y` ems from
        // the baseline, across its advance, against the panel above its bowl.
        let advance = panels::measure("d");
        let panel = f32::from(pixel(at([0.0, -0.6])[0] - 2, at([0.0, -0.6])[1])[0]);
        let coverage = |y: f32| {
            let ([from, row], [to, _]) = (at([0.0, y]), at([advance, y]));
            (from..=to).map(|x| 1.0 - f32::from(pixel(x, row)[0]) / panel).collect::<Vec<_>>()
        };
        // Above its bowl only its stem, on the right; across the bowl, the bowl's
        // left side and the stem, with a hole between. Mirrored or upside down, it
        // would not be so.
        let above = coverage(-0.6);
        let (stem_left, stem_right) = above.split_at(above.len() / 2);
        assert!(stem_left.iter().all(|&c| c < 0.2) && stem_right.iter().any(|&c| c > 0.7), "{above:?}");
        let bowl = coverage(-0.25);
        let third = bowl.len() / 3;
        let parts = [&bowl[..third], &bowl[third..2 * third], &bowl[2 * third..]];
        assert!(parts[0].iter().any(|&c| c > 0.7) && parts[2].iter().any(|&c| c > 0.7), "{bowl:?}");
        assert!(parts[1].iter().any(|&c| c < 0.2), "{bowl:?}");
        // Drawn again into the same buffer, once its first frame is waited for, with
        // the head turned 45° to the left: the second panel.
        draw(Quat::from_rotation_vector([0.0, std::f32::consts::FRAC_PI_4, 0.0]), &plain, &[]);
        assert!(near(pixel(middle + 40, row), PLAIN[1]), "the second panel {:?}", pixel(middle + 40, row));
        // An app's view in place of the first panel, seen ahead: its background,
        // dark and opaque, and its text, light, at its top left: the count, in the
        // panel's first 90 pixels across and 30 down.
        let view = s4_conduit::s4_rui::View::new(s4_conduit::s4_rui::view::column().text("count 0").button("+", ()));
        let root = Box::new(view.into_protocol());
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let layout = panels::Layout::new(&document, VIEWPORT);
        let mut shown: Panels = Default::default();
        let view = layout.draw(&mut panels::Kept::default());
        let levels = view.levels().iter().map(|level| Level::new(0.into(), VIEWPORT, level)).collect();
        shown[0] = Some(Shown { levels, ..Shown::default() });
        draw(Quat::IDENTITY, &shown, &[]);
        let [r, g, b, _] = Role::Panel.color();
        let dark = [r, g, b];
        assert!(near(pixel(middle, row + 100), dark), "the view's background {:?}", pixel(middle, row + 100));
        let ([left, top], [right, _]) = (screen(first[5].at), screen(first[1].at));
        let [x0, y0] = [left.ceil(), top.ceil()].map(|t| t as u32);
        let scale = (right - left) / VIEWPORT.pixel_width as f32;
        let [across, down] = [90.0, 30.0].map(|t| (t * scale) as u32);
        let text = (x0..x0 + across).flat_map(|x| (y0..y0 + down).map(move |y| (x, y)));
        assert!(text.clone().map(|(x, y)| pixel(x, y)[0]).max().is_some_and(|r| r > 120), "no text");
        // A second level, over that text: its solid quad hides it, though the
        // text is blended, and its own ink shows over that.
        let quad = |rect, uv, role: Role| panels::Quad::new(rect, uv, role.color());
        let quads = |rect, uv, role| placed(0, &[quad(rect, uv, role)]);
        let solid = quads([[-60.0, -60.0], [600.0, 300.0]], panels::SOLID, Role::Accent);
        let ink = quads([[300.0, 100.0], [400.0, 200.0]], panels::SOLID, Role::Danger);
        let [x, y] = screen(std::array::from_fn(|i| (ink[1].at[i] + ink[5].at[i]) / 2.0)).map(|at| at as u32);
        let view = shown[0].as_mut().unwrap();
        view.levels = [view.levels[0].clone(), Level { solid, ink, ..Level::default() }].into();
        draw(Quat::IDENTITY, &shown, &[]);
        let [accent, danger] = [Role::Accent, Role::Danger].map(|role| [0, 1, 2].map(|c| role.color()[c]));
        assert!(text.clone().all(|(x, y)| near(pixel(x, y), accent)), "the text shows through the level over it");
        assert!(near(pixel(x, y), danger), "the ink of the level over it {:?}", pixel(x, y));
        // A box ahead, in front of the first panel, turned to show three of its faces: the
        // middle of each is the box's colour as the light shades that face, the panel
        // behind it hidden, each face shaded apart; and beside it, the panel.
        let rotation = Quat::from_rotation_vector([0.0, 0.5, 0.0]) * Quat::from_rotation_vector([0.4, 0.0, 0.0]);
        let (at, half, rgb) = ([0.0, 0.0, -1.3], 0.12, [200, 120, 40]);
        let ahead = cuboid(at, rotation, [2.0 * half; 3], rgb);
        draw(Quat::IDENTITY, &plain, &[std::slice::from_ref(&ahead)]);
        assert_eq!(pixel(middle + 200, row), beside, "the panel beside the box");
        let dot = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        // From the eye, which the head facing ahead holds ahead of the origin.
        let from_eye = |[x, y, z]: [f32; 3]| [x, y, z - glasses::NECK.to_eye[2]];
        // The box's colour on a face of `normal`, a unit, by the wrapped Lambert.
        let lit = |rgb: [u8; 3], normal| {
            rgb.map(|c| f32::from(c) * (AMBIENT + (1.0 - AMBIENT) * (0.5 + 0.5 * dot(normal, LIGHT))))
        };
        // The colours of the faces of `cuboid` seen from the eye, each as the light
        // shades it, in its middle.
        let faces = |cuboid: &Cuboid| {
            let mut faces = Vec::new();
            for (axis, sign) in (0..3).flat_map(|axis| [(axis, 0.5), (axis, -0.5)]) {
                let out: [f32; 3] = std::array::from_fn(|i| cuboid.model[axis][i] * sign);
                let centre: [f32; 3] = std::array::from_fn(|i| cuboid.model[3][i] + out[i]);
                if dot(out, from_eye(centre)) >= 0.0 {
                    continue;
                }
                let lit = lit(cuboid.rgb, out.map(|t| t / dot(out, out).sqrt())).map(|c| c.round() as u8);
                let [x, y] = screen(centre).map(|at| at as u32);
                assert!(near(pixel(x, y), lit), "a face of {out:?}: {:?}, not {lit:?}", pixel(x, y));
                faces.push(lit);
            }
            faces
        };
        let seen = faces(&ahead);
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|a| seen.iter().filter(|b| a[0].abs_diff(b[0]) > 20).count() == 2), "{seen:?}");
        // A box behind the first panel does not show through it.
        let (at, half) = ([-0.5, 0.0, -3.0], 0.15);
        draw(Quat::IDENTITY, &plain, &[&[cuboid(at, Quat::IDENTITY, [2.0 * half; 3], rgb)]]);
        let [x, y] = screen([at[0], at[1], at[2] + half]).map(|at| at as u32);
        assert_eq!(pixel(x, y), pixel(middle + 100, y), "behind the panel");
        // An app's view with a box in its volume, at rest, turned to show three of
        // its faces: the middle of each is the box's colour as the light shades that
        // face, the view behind it hidden; and every pixel of the box is within the
        // volume's rect, as the eye sees it.
        let (view, rect) = crate::views::tests::at_rest();
        let [at_rest] = &view.boxes[..] else { panic!("{view:?}") };
        let mut shown: Panels = Default::default();
        shown[0] = Some(view.clone());
        draw(Quat::IDENTITY, &shown, &[]);
        assert_eq!(faces(at_rest).len(), 3);
        let corners = placed(0, &[panels::Quad::new(rect, panels::SOLID, [0; 4])]);
        let ([from_x, from_y], [to_x, to_y]) = (screen(corners[5].at), screen(corners[1].at));
        let blue = (0..width).flat_map(|x| (0..height).map(move |y| (x, y))).filter(|&(x, y)| {
            let [r, _, b] = pixel(x, y);
            b >= r.saturating_add(40)
        });
        let blue: Vec<_> = blue.collect();
        assert!(blue.len() > 100, "the box shows in {} pixels", blue.len());
        for (x, y) in blue {
            let [x, y] = [x, y].map(|at| at as f32 + 0.5);
            assert!((from_x - 1.0..to_x + 1.0).contains(&x) && (from_y - 1.0..to_y + 1.0).contains(&y), "{x} {y}");
        }
        // The most boxes a frame draws, in parts as views give them: a grid of 64
        // by 32 before the first panel, each box of its own colour and turned its
        // own way. A few of them, either side of a part's end too, show their colour
        // as the light shades it on the face each turns most to the eye. A box past
        // the most, on the first's line of sight and nearer, so that it would hide
        // the first, is not drawn: the first shows. Then a frame of the first part
        // alone shows, where the others were, what a frame with no box did.
        let (step, half) = (0.02, 0.006);
        let grid: Vec<Cuboid> = (0..MAX_BOXES)
            .map(|n| {
                let (across, down) = (n % 64, n / 64);
                let at = [(across as f32 - 31.5) * step, (15.5 - down as f32) * step, -2.0];
                let turn = Quat::from_rotation_vector([(n % 5) as f32 * 0.1 - 0.2, (n % 7) as f32 * 0.1 - 0.3, 0.0]);
                let rgb = [(8 * (across % 32)) as u8, (8 * down) as u8, if across < 32 { 96 } else { 160 }];
                cuboid(at, turn, [2.0 * half; 3], rgb)
            })
            .collect();
        // Where the middle of the face of `cuboid` turned most to the eye shows, and
        // its colour there.
        let front = |cuboid: &Cuboid| {
            let unit = |v: [f32; 3]| v.map(|t| t / dot(v, v).sqrt());
            let centre = |out: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| cuboid.model[3][i] + out[i]) };
            let facing = |out: [f32; 3]| dot(unit(out), unit(from_eye(centre(out))));
            let outs = (0..3).flat_map(|axis| {
                [0.5, -0.5].map(|sign| -> [f32; 3] { std::array::from_fn(|i| cuboid.model[axis][i] * sign) })
            });
            let out = outs.min_by(|a, b| facing(*a).total_cmp(&facing(*b))).unwrap();
            let [x, y] = screen(centre(out)).map(|at| at as u32);
            ([x, y], lit(cuboid.rgb, unit(out)).map(|c| c.round() as u8))
        };
        let sampled = [0, VIEW_BOXES - 1, VIEW_BOXES, 1000, 1500, MAX_BOXES - 1];
        draw(Quat::IDENTITY, &plain, &[]);
        let without = sampled.map(|n| {
            let ([x, y], _) = front(&grid[n]);
            pixel(x, y)
        });
        let first = grid[0].model[3];
        let past = cuboid([first[0] * 0.95, first[1] * 0.95, -1.9], Quat::IDENTITY, [2.0 * half; 3], [255, 0, 255]);
        let mut parts: Vec<&[Cuboid]> = grid.chunks(VIEW_BOXES).collect();
        parts.push(std::slice::from_ref(&past));
        draw(Quat::IDENTITY, &plain, &parts);
        for n in sampled {
            let ([x, y], lit) = front(&grid[n]);
            assert!(near(pixel(x, y), lit), "box {n}: {:?}, not {lit:?}", pixel(x, y));
        }
        draw(Quat::IDENTITY, &plain, &parts[..1]);
        for (n, without) in sampled.into_iter().zip(without) {
            let ([x, y], lit) = front(&grid[n]);
            let expected = if n < VIEW_BOXES { lit } else { without };
            assert!(near(pixel(x, y), expected), "box {n} alone: {:?}, not {expected:?}", pixel(x, y));
        }
        assert!(timed > 0, "no frame's GPU time was known");
    }

    /// The reticle is a ring in the middle of what an eye sees, about 19 of the glasses'
    /// pixels across and 2 wide, with a dark rim of one either side, all sharp: what is within
    /// it, and past it, shows. It is so over a panel, over another once the head turned, and
    /// over a box that is nearer.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn the_reticle_is_a_ring_to_look_through() {
        let (card, gpu) = open();
        let (width, height) = (1920, 1080);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let plain = plain();
        let [r, g, b, _] = Role::Focus.color();
        let near_by = cuboid([0.0, 0.0, -1.3], Quat::IDENTITY, [0.2; 3], [230, 120, 90]);
        let turned = Quat::from_rotation_vector([0.0, std::f32::consts::FRAC_PI_4, 0.0]);
        for (orientation, boxes) in
            [(Quat::IDENTITY, &[][..]), (turned, &[]), (Quat::IDENTITY, std::slice::from_ref(&near_by))]
        {
            drawn(gpu.draw(&mut target, &scene(orientation, None, &plain, &[boxes]), None).unwrap());
            // Out from the middle, which is between two pixels, to each side.
            for [across, down] in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
                let at = |side: u32, way: i32, far| (side as i32 / 2 + way * far + way.min(0)) as u32;
                let out: Vec<_> = (0..20).map(|far| pixel(at(width, across, far), at(height, down, far))).collect();
                assert!(near(out[8], [r, g, b]), "{out:?}");
                assert!(out[..6].iter().chain(&out[11..]).all(|&rgb| near(rgb, out[19])), "{out:?}");
                assert!([out[6], out[9]].iter().all(|rgb| rgb[0] < out[19][0] - 20), "{out:?}");
            }
        }
    }

    /// While the glasses' stereo picture may be broken, nothing but the background is drawn, to either eye.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn only_the_background_is_drawn_of_a_scene_that_leaves_it() {
        let (card, gpu) = open();
        let (width, height) = (3840, 1080);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let plain = plain();
        let near_by = [cuboid([0.0, -0.25, -1.3], Quat::IDENTITY, [0.24; 3], [230, 40, 40])];
        let boxes = [&near_by[..]];
        let mut scene = scene(Quat::IDENTITY, Some([width, height]), &plain, &boxes);
        scene.menu = &plain[1].as_ref().unwrap().levels;
        markers().next().into_iter().for_each(|marker| scene.marks(marker, None, [width, height], &mut Marks::default()));
        let mut others = |scene: &Scene| {
            drawn(gpu.draw(&mut target, scene, None).unwrap());
            let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            all.filter(|&(x, y)| !near(pixel(x, y), DARK)).count()
        };
        assert!(others(&scene) > 0);
        scene.leaves_background();
        assert_eq!(others(&scene), 0);
    }

    /// The scene seen ahead side by side, a half to each eye, drawn into a buffer of the
    /// glasses' stereo mode, the left eye's half on the left: in each, the background in
    /// its corners and the first panel, as grey. The panel's left edge shows where each eye
    /// sees it, and the reticle where each sees the panel's middle, so the eyes meet on
    /// both at once. A box nearer than the panel shows where each eye sees it, between its
    /// front's middle and its back's.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn side_by_side_each_eye_is_drawn_on_its_half() {
        let (card, gpu) = open();
        let (width, height) = (3840, 1080);
        let (mut target, pixel) = buffer(&card, &gpu, width, height);
        let plain = plain();
        let stereo = Some([width, height]);
        let mut draw = |boxes: &[&[Cuboid]]| {
            drawn(gpu.draw(&mut target, &scene(Quat::IDENTITY, stereo, &plain, boxes), None).unwrap());
        };
        draw(&[]);
        let ahead = scene(Quat::IDENTITY, stereo, &plain, &[]);
        let eyes = ahead.eyes([width, height]);
        let [left_eye, right_eye] = &eyes[..] else { panic!("{eyes:?}") };
        assert_eq!([left_eye.x, left_eye.width, right_eye.x, right_eye.width], [0, 1920, 1920, 1920]);
        let row = height / 2;
        for eye in &eyes {
            for (x, y) in [(eye.x, 0), (eye.x + eye.width - 1, height - 1)] {
                assert!(near(pixel(x, y), DARK), "background {x} {y}: {:?}", pixel(x, y));
            }
        }
        for x in [960, 1920 + 960] {
            assert!(near(pixel(x, row + 100), PLAIN[0]), "the first panel at {x}: {:?}", pixel(x, row + 100));
        }
        // On row `y` of `eye`'s half, the first and the last pixel whose colour
        // `is`, if any.
        let span = |eye: &Eye, y: u32, is: &dyn Fn([u8; 3]) -> bool| {
            let mut xs = (eye.x..eye.x + eye.width).filter(|&x| is(pixel(x, y)));
            let first = xs.next();
            first.map(|first| [first, xs.last().unwrap_or(first)].map(|x| x as f32))
        };
        for eye in &eyes {
            // Below its word, the panel's left edge: the middle of the first pixel
            // it covers is within a pixel of where the eye sees its top left corner
            // across.
            let [edge, _] = span(eye, row + 100, &|rgb| !near(rgb, DARK)).unwrap();
            let expected = screen(eye, height, ahead.world[0][0].solid[5].at)[0];
            assert!((edge + 0.5 - expected).abs() <= 1.0, "the panel's edge at {edge}, not {expected}");
            // The reticle's ring, on the panel's middle, as wide to either eye.
            let brass = |[r, _, b]: [u8; 3]| r >= b.saturating_add(90);
            let [first, last] = span(eye, row, &brass).unwrap();
            let expected = screen(eye, height, [0.0, 0.0, -2.5])[0];
            assert!(
                ((first + last + 1.0) / 2.0 - expected).abs() <= 0.5 && (18.0..=20.0).contains(&(last + 1.0 - first)),
                "the reticle {first} to {last}, not {expected}"
            );
        }
        // A box straight ahead, below the reticle, nearer than the panel: of it,
        // its front is seen most, then its top.
        let (at, half) = ([0.0, -0.25, -1.3], 0.12);
        draw(&[&[cuboid(at, Quat::IDENTITY, [2.0 * half; 3], [230, 40, 40])]]);
        let red = |[r, g, b]: [u8; 3]| r >= g.saturating_add(80) && r >= b.saturating_add(80);
        for eye in &eyes {
            // Where its pixels are across, on average.
            let all = (eye.x..eye.x + eye.width).flat_map(|x| (0..height).step_by(8).map(move |y| (x, y)));
            let xs: Vec<u32> = all.filter(|&(x, y)| red(pixel(x, y))).map(|(x, _)| x).collect();
            assert!(xs.len() > 1000, "the box shows in {} pixels", xs.len());
            let seen = xs.iter().sum::<u32>() as f32 / xs.len() as f32 + 0.5;
            let [front, back] = [half, -half].map(|z| screen(eye, height, [at[0], at[1], at[2] + z])[0]);
            let (from, to) = (front.min(back) - 1.0, front.max(back) + 1.0);
            assert!((from..to).contains(&seen), "the box at {seen}, not {from} to {to}");
        }
    }
}
