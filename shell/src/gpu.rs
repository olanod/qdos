//! The GPU, through a Vulkan driver this module loads itself, with no Vulkan loader:
//! it draws the scene into the display's buffers, imported as linear images. The
//! shell's Vulkan calls, all `unsafe`, are here: Vulkan's API is C's.

use std::{
    ffi::CStr,
    io::Cursor,
    mem,
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    path::Path,
    time::Duration,
};

use ash::{ext, khr, vk};

use crate::{
    Result, failed,
    scene::{Matrix, PANELS, Scene},
};

/// The longest a wait for the GPU may take: a frame takes milliseconds. Past it the
/// GPU counts as hung.
pub const TIMEOUT: Duration = Duration::from_secs(2);
/// The display's buffers are padded to rows of a multiple of this many pixels, for a
/// GPU that draws only rows of whole units, as Mesa's PowerVR driver does: of its
/// PBE's line stride.
pub const ROW_PIXELS: u32 = 64;

/// The display's buffers: XRGB8888, a pixel in 4 bytes, blue first.
const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
/// `DRM_FORMAT_MOD_LINEAR`: rows one after the other, the only layout the A733's
/// display reads.
const LINEAR: u64 = 0;
/// The colour around the shapes.
const BACKGROUND: [f32; 4] = [0.02, 0.02, 0.08, 1.0];

/// The shaders, `scene.wgsl` compiled by the build script.
const SHADERS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/scene.spv"));
/// Their push constants: what takes the shapes of a draw to clip space.
type Constants = Matrix;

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
    device: ash::Device,
    family: u32,
    queue: vk::Queue,
    memory_fd: khr::external_memory_fd::Device,
    semaphore_fd: khr::external_semaphore_fd::Device,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    commands: vk::CommandPool,
    /// As the driver names it.
    pub name: String,
}

/// One of the display's buffers, as an image the GPU draws into.
pub struct Target {
    image: vk::Image,
    framebuffer: vk::Framebuffer,
    extent: vk::Extent2D,
    commands: vk::CommandBuffer,
    /// Signalled once its last frame is drawn.
    drawn: vk::Fence,
    /// Signalled with it, for the display, which gets it as a sync file.
    shown: vk::Semaphore,
}

impl Gpu {
    /// Loads the Vulkan driver at `driver` and opens its first GPU. Nothing is
    /// destroyed, the driver is never unloaded: the process ends with the GPU, and
    /// after a timeout it must not wait for it.
    pub fn open(driver: &Path) -> Result<Gpu> {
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
        // none of their objects is destroyed.
        unsafe {
            let app = vk::ApplicationInfo::default().application_name(c"qdos-shell").api_version(vk::API_VERSION_1_2);
            let instance = entry
                .create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)
                .map_err(failed("creating the instance"))?;
            let physicals = instance.enumerate_physical_devices().map_err(failed("enumerating the GPUs"))?;
            let physical = *physicals.first().ok_or("no GPU: the Vulkan driver found none")?;
            let properties = instance.get_physical_device_properties(physical);
            let name = properties.device_name_as_c_str().unwrap_or(c"?").to_string_lossy().into_owned();
            check(&instance, physical)?;
            let family = instance
                .get_physical_device_queue_family_properties(physical)
                .iter()
                .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .ok_or("the GPU lacks a graphics queue")? as u32;
            let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
            let extensions = EXTENSIONS.map(CStr::as_ptr);
            let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&extensions);
            let device = instance.create_device(physical, &info, None).map_err(failed("creating the device"))?;
            let queue = device.get_device_queue(family, 0);
            let memory_fd = khr::external_memory_fd::Device::new(&instance, &device);
            let semaphore_fd = khr::external_semaphore_fd::Device::new(&instance, &device);
            let render_pass = render_pass(&device)?;
            let (layout, pipeline) = pipeline(&device, render_pass)?;
            let pool = vk::CommandPoolCreateInfo::default()
                .queue_family_index(family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            let commands = device.create_command_pool(&pool, None).map_err(failed("creating the command pool"))?;
            Ok(Gpu { device, family, queue, memory_fd, semaphore_fd, render_pass, layout, pipeline, commands, name })
        }
    }

    /// The display's buffer `dmabuf` of `size` bytes, `width` by `height` pixels of
    /// XRGB8888 in rows of `pitch` bytes, as a target to draw into. Refused if the
    /// driver needs more than `size` bytes for it.
    pub fn target(&self, dmabuf: OwnedFd, size: u64, width: u32, height: u32, pitch: u32) -> Result<Target> {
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
            let view = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(FORMAT)
                .subresource_range(COLOR);
            let view = device.create_image_view(&view, None).map_err(failed("creating an image view"))?;
            let views = [view];
            let framebuffer = vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&views)
                .width(width)
                .height(height)
                .layers(1);
            let framebuffer =
                device.create_framebuffer(&framebuffer, None).map_err(failed("creating a framebuffer"))?;
            let commands = vk::CommandBufferAllocateInfo::default().command_pool(self.commands).command_buffer_count(1);
            let commands =
                device.allocate_command_buffers(&commands).map_err(failed("allocating a command buffer"))?[0];
            let drawn = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
            let drawn = device.create_fence(&drawn, None).map_err(failed("creating a fence"))?;
            let mut export =
                vk::ExportSemaphoreCreateInfo::default().handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
            let shown = vk::SemaphoreCreateInfo::default().push_next(&mut export);
            let shown = device.create_semaphore(&shown, None).map_err(failed("creating a semaphore"))?;
            Ok(Target { image, framebuffer, extent, commands, drawn, shown })
        }
    }

    /// Draws `scene` into `target` once its last frame is drawn, waiting at most
    /// `TIMEOUT` for that. Returns the sync file that signals once this frame is,
    /// or none if it is already.
    pub fn draw(&self, target: &Target, scene: &Scene) -> Result<Option<OwnedFd>> {
        let (device, commands) = (&self.device, target.commands);
        // SAFETY: valid handles and structures, as in `open`; the command buffer
        // and the image are not in use once the fence of their last frame signalled.
        unsafe {
            match device.wait_for_fences(&[target.drawn], true, TIMEOUT.as_nanos() as u64) {
                Err(vk::Result::TIMEOUT) => {
                    return Err(
                        format!("the GPU did not finish a frame within {} s: it hangs", TIMEOUT.as_secs()).into()
                    );
                }
                waited => waited.map_err(failed("waiting for a frame"))?,
            }
            device.reset_fences(&[target.drawn]).map_err(failed("resetting a fence"))?;
            device
                .reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())
                .map_err(failed("resetting a command buffer"))?;
            let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            device.begin_command_buffer(commands, &begin).map_err(failed("recording a frame"))?;
            let clear = [vk::ClearValue { color: vk::ClearColorValue { float32: BACKGROUND } }];
            let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: target.extent };
            let pass = vk::RenderPassBeginInfo::default()
                .render_pass(self.render_pass)
                .framebuffer(target.framebuffer)
                .render_area(area)
                .clear_values(&clear);
            device.cmd_begin_render_pass(commands, &pass, vk::SubpassContents::INLINE);
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            let (width, height) = (target.extent.width as f32, target.extent.height as f32);
            let viewport = vk::Viewport { width, height, max_depth: 1.0, ..Default::default() };
            device.cmd_set_viewport(commands, 0, &[viewport]);
            device.cmd_set_scissor(commands, 0, &[area]);
            // The panels in the world, then the marker on the head: two triangles each.
            let [world, on_head] = scene.clips(width / height);
            for (clip, instances, first) in [(world, PANELS, 0), (on_head, 1, PANELS)] {
                let constants: Vec<u8> = clip.as_flattened().iter().flat_map(|c| c.to_ne_bytes()).collect();
                device.cmd_push_constants(commands, self.layout, vk::ShaderStageFlags::VERTEX, 0, &constants);
                device.cmd_draw(commands, 6, instances, 0, first);
            }
            device.cmd_end_render_pass(commands);
            // Handed to the display, which reads it as it is: its contents are kept.
            let release = vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(self.family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .image(target.image)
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
            device.end_command_buffer(commands).map_err(failed("recording a frame"))?;
            let (buffers, shown) = ([commands], [target.shown]);
            let submit = vk::SubmitInfo::default().command_buffers(&buffers).signal_semaphores(&shown);
            device.queue_submit(self.queue, &[submit], target.drawn).map_err(failed("submitting a frame"))?;
            let sync_file = vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(target.shown)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
            // It leaves the semaphore unsignalled, for the next frame; -1 if signalled.
            let fd = self.semaphore_fd.get_semaphore_fd(&sync_file).map_err(failed("exporting a frame's sync file"))?;
            Ok((fd >= 0).then(|| OwnedFd::from_raw_fd(fd)))
        }
    }
}

/// The whole of a colour image.
const COLOR: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// Fails unless `physical` has `EXTENSIONS`, imports a linear XRGB8888 dma-buf it
/// can draw into, and exports a semaphore as a sync file.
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

/// One subpass that clears the image and draws into it, which leaves it a colour
/// attachment.
///
/// # Safety
/// `device` is valid.
unsafe fn render_pass(device: &ash::Device) -> Result<vk::RenderPass> {
    let attachments = [vk::AttachmentDescription::default()
        .format(FORMAT)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .final_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
    let color = [vk::AttachmentReference { attachment: 0, layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL }];
    let subpasses = [vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&color)];
    // The clear waits for the image's last use, as it starts.
    let dependencies = [vk::SubpassDependency::default()
        .src_subpass(vk::SUBPASS_EXTERNAL)
        .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)];
    let info =
        vk::RenderPassCreateInfo::default().attachments(&attachments).subpasses(&subpasses).dependencies(&dependencies);
    // SAFETY: as the caller ensures.
    unsafe { device.create_render_pass(&info, None) }.map_err(failed("creating the render pass"))
}

/// The pipeline that draws the shapes, and its layout: the push constants of the
/// vertex shader, the viewport set at each frame.
///
/// # Safety
/// `device` is valid, and `render_pass` its.
unsafe fn pipeline(device: &ash::Device, render_pass: vk::RenderPass) -> Result<(vk::PipelineLayout, vk::Pipeline)> {
    let code = ash::util::read_spv(&mut Cursor::new(SHADERS)).map_err(failed("reading the shaders"))?;
    let constants = [vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::VERTEX)
        .size(size_of::<Constants>() as u32)];
    // SAFETY: as the caller ensures; the module is the build script's SPIR-V.
    unsafe {
        let module = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)
            .map_err(failed("loading the shaders"))?;
        let layout = device
            .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&constants), None)
            .map_err(failed("creating the pipeline layout"))?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(module)
                .name(c"vs_main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(module)
                .name(c"fs_main"),
        ];
        let vertices = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly =
            vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let samples =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA)];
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
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .render_pass(render_pass);
        let pipelines = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
            .map_err(|(_, result)| failed("creating the pipeline")(result))?;
        Ok((layout, pipelines[0]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        mm::{MapFlags, ProtFlags, mmap},
    };
    use std::{env, fs};

    /// The scene seen ahead through the Air 2 Pro's optics drawn into a dumb buffer of
    /// the host's first card, read back through its dma-buf: the background in the
    /// corners, the marker in the middle and the first panel, white, above it.
    #[test]
    #[ignore = "draws with the host's GPU: run with its driver in QDOS_VULKAN_DRIVER"]
    fn the_scene_is_drawn_into_a_display_buffer() {
        let driver = env::var_os("QDOS_VULKAN_DRIVER").expect("the host's Vulkan driver in QDOS_VULKAN_DRIVER");
        let cards = fs::read_dir("/dev/dri").unwrap().flatten().map(|entry| entry.path());
        let card = cards.filter(|path| path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card"))).min();
        let card = rusty_drm::open(card.expect("a card")).unwrap();
        let (width, height) = (640, 480);
        let dumb = rusty_drm::create_dumb(&card, width, height).unwrap();
        let dmabuf = rusty_drm::export(&card, dumb.handle).unwrap();
        let pixels = dmabuf.try_clone().unwrap();
        let gpu = Gpu::open(Path::new(&driver)).unwrap();
        let target = gpu.target(dmabuf, dumb.size, width, height, dumb.pitch).unwrap();
        let scene = Scene { orientation: glasses::Quat::IDENTITY, fov: glasses::MODELS[0].fov };
        if let Some(drawn) = gpu.draw(&target, &scene).unwrap() {
            let timeout = Timespec::try_from(TIMEOUT).unwrap();
            let polled = poll(&mut [PollFd::new(&drawn, PollFlags::IN)], Some(&timeout)).unwrap();
            assert_eq!(polled, 1, "not drawn in time");
        }
        let size = dumb.size as usize;
        // SAFETY: a shared mapping of the buffer, read once the GPU is done with it.
        let bytes = unsafe {
            let map = mmap(std::ptr::null_mut(), size, ProtFlags::READ, MapFlags::SHARED, &pixels, 0).unwrap();
            std::slice::from_raw_parts(map.cast::<u8>(), size)
        };
        // Red, green and blue, from the blue first of XRGB8888.
        let pixel = |x: u32, y: u32| {
            let at = (y * dumb.pitch + x * 4) as usize;
            [bytes[at + 2], bytes[at + 1], bytes[at]]
        };
        let near = |[r, g, b]: [u8; 3], [er, eg, eb]: [u8; 3]| {
            [r.abs_diff(er), g.abs_diff(eg), b.abs_diff(eb)].iter().all(|&d| d <= 2)
        };
        assert!(near(pixel(0, 0), [5, 5, 20]), "background {:?}", pixel(0, 0));
        assert!(near(pixel(width - 1, height - 1), [5, 5, 20]), "background {:?}", pixel(width - 1, height - 1));
        // The marker reaches 25 pixels up, the panel 151.
        let [r, g, b] = pixel(width / 2, height / 2);
        assert!(r > 240 && (200..235).contains(&g) && b < 70, "the marker {:?}", [r, g, b]);
        let panel = pixel(width / 2, height / 2 - 100);
        assert!(panel.iter().all(|&c| c > 180), "the first panel {panel:?}");
    }
}
