//! A window of a desktop, drawn into through the system's Vulkan loader: the desktop's own
//! images, a swapchain's, in place of the display's buffers.

use std::{
    ffi::{CStr, c_char},
    mem::{self, ManuallyDrop},
    slice,
    time::Duration,
};

use ash::{khr, vk};
use models::Pose;
use panels::Atlas;

use super::{Backdrop, Canvas, FORMAT, Gpu, Looked, Target, Things};
use crate::{Result, failed, scene::Scene};

/// What the GPU needs to show in a window.
const EXTENSIONS: [&CStr; 1] = [khr::swapchain::NAME];
/// What a window's images may be, the first that it can have: those of a phone have red first.
const FORMATS: [vk::Format; 2] = [FORMAT, vk::Format::R8G8B8A8_UNORM];
/// The colours in them.
const COLORS: vk::ColorSpaceKHR = vk::ColorSpaceKHR::SRGB_NONLINEAR;
/// The longest a frame waits for an image of a window that the desktop does not show.
const FREE: Duration = Duration::from_millis(100);

/// A window, and the GPU that draws into it.
pub struct Window {
    gpu: Gpu,
    entry: ManuallyDrop<ash::Entry>,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    surfaces: khr::surface::Instance,
    /// Null while the window has none.
    surface: vk::SurfaceKHR,
    swapchains: khr::swapchain::Device,
    /// The swapchain, null before the first, and the size it is for, unless a new one is due.
    swapchain: vk::SwapchainKHR,
    size: Option<[u32; 2]>,
    /// Whether that was no longer quite right for the window as it last showed.
    late: bool,
    /// Its images, each with what is signalled as the desktop is done with it; and such a
    /// semaphore for the next image, as which that is is known only once it is asked for.
    images: Vec<(Target, vk::Semaphore)>,
    next: vk::Semaphore,
    /// The world behind the scenes, from when one first shows: until it is made the scene's background
    /// does. Whether the last scene had it; and whether the GPU draws one at all.
    backdrop: Option<Backdrop>,
    has_world: bool,
    draws_worlds: bool,
}

impl Window {
    /// The window whose surface `surface` makes, of an instance of Vulkan with the
    /// `extensions` it needs, on the first GPU that shows in it, with `atlas` for the quads. It shows
    /// no world if that GPU is the processor, which would take a tenth of a second and more for each
    /// frame of it.
    /// As with [`Gpu::open`], little is destroyed: what a new size replaces and, as this is
    /// dropped, what is of the window; and the loader that `entry` is of is never unloaded.
    ///
    /// # Safety
    /// `extensions` are names, and the window outlives this.
    pub unsafe fn open(
        entry: ash::Entry,
        extensions: &[*const c_char],
        surface: impl FnOnce(&ash::Entry, &ash::Instance) -> ash::prelude::VkResult<vk::SurfaceKHR>,
        atlas: &Atlas,
    ) -> Result<Window> {
        // Whatever fails from here on, its instance is still there.
        let entry = ManuallyDrop::new(entry);
        let app = vk::ApplicationInfo::default().application_name(c"qdos").api_version(vk::API_VERSION_1_2);
        let info = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(extensions);
        // SAFETY: valid handles and structures, as in `Gpu::open`.
        unsafe {
            let instance = entry.create_instance(&info, None).map_err(failed("creating the instance"))?;
            let surface = surface(&entry, &instance).map_err(failed("a surface of the window"))?;
            let surfaces = khr::surface::Instance::new(&entry, &instance);
            let gpus = instance.enumerate_physical_devices().map_err(failed("enumerating the GPUs"))?;
            let shows = |&physical: &vk::PhysicalDevice| {
                let has = instance.enumerate_device_extension_properties(physical).ok()?;
                let has = |name: &CStr| has.iter().any(|e| e.extension_name_as_c_str() == Ok(name));
                let formats = surfaces.get_physical_device_surface_formats(physical, surface).ok()?;
                let format = format(&formats).filter(|_| EXTENSIONS.iter().all(|name| has(name)))?;
                let families = instance.get_physical_device_queue_family_properties(physical);
                let family = (0..).zip(families).find(|&(index, family)| {
                    family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                        && surfaces.get_physical_device_surface_support(physical, index, surface) == Ok(true)
                });
                Some((physical, family?.0, format))
            };
            let (physical, family, format) = gpus.iter().find_map(shows).ok_or("no GPU shows in a window")?;
            let is = instance.get_physical_device_properties(physical).device_type;
            let gpu = Gpu::new(&instance, physical, family, &EXTENSIONS, format, atlas)?;
            let swapchains = khr::swapchain::Device::new(&instance, &gpu.device);
            let next = gpu.semaphore()?;
            Ok(Window {
                gpu,
                entry,
                instance,
                physical,
                surfaces,
                surface,
                swapchains,
                swapchain: vk::SwapchainKHR::null(),
                size: None,
                late: false,
                images: Vec::new(),
                next,
                backdrop: None,
                has_world: false,
                draws_worlds: is != vk::PhysicalDeviceType::CPU,
            })
        }
    }

    /// Lets go of the window's surface, which the system takes back as its user leaves the app, as on a phone. All
    /// else stays. Until it [comes back](Self::come_back), nothing shows.
    pub fn leave(&mut self) {
        // SAFETY: as in `resize`; and nothing draws into the window any more.
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.swapchains.destroy_swapchain(mem::take(&mut self.swapchain), None);
            self.surfaces.destroy_surface(mem::take(&mut self.surface), None);
        }
        (self.size, self.late) = (None, false);
    }

    /// Shows in the surface that `surface` makes of the window, as `open` does, in place of the last.
    ///
    /// # Safety
    /// The window outlives this, or has its surface until this `leave`s it.
    pub unsafe fn come_back(
        &mut self,
        surface: impl FnOnce(&ash::Entry, &ash::Instance) -> ash::prelude::VkResult<vk::SurfaceKHR>,
    ) -> Result<()> {
        self.leave();
        let (surfaces, physical) = (&self.surfaces, self.physical);
        // SAFETY: valid handles and structures, as in `Gpu::open`.
        let shows = unsafe {
            self.surface = surface(&self.entry, &self.instance).map_err(failed("a surface of the window"))?;
            surfaces.get_physical_device_surface_support(physical, self.gpu.family, self.surface) == Ok(true)
                && surfaces
                    .get_physical_device_surface_formats(physical, self.surface)
                    .is_ok_and(|formats| format(&formats) == Some(self.gpu.format))
        };
        if shows { Ok(()) } else { Err("the GPU shows in the window no more".into()) }
    }

    /// The GPU, as its driver names it.
    pub fn gpu_name(&self) -> &str {
        &self.gpu.name
    }

    /// How long after the scene drawn last the next is due, as a world is behind it, or will be, which
    /// goes on by itself.
    pub fn again(&self) -> Option<Duration> {
        self.backdrop.as_ref().filter(|_| self.has_world)?.again()
    }

    /// Whether the world sways, as [`Backdrop::sways`] says.
    pub fn sways(&self) -> bool {
        self.backdrop.as_ref().is_some_and(|backdrop| self.has_world && backdrop.sways())
    }

    /// Where who looks from a place in the world this way looks on what a screen in it shows ([`Backdrop::looked_on`]).
    pub fn looked_on(&self, look: [[f32; 3]; 2]) -> Option<Looked> {
        Some(self.backdrop.as_ref().filter(|_| self.has_world)?.looked_on(look)?.0)
    }

    /// Where the world rests, as `Backdrop::rests` says.
    pub fn rests(&self) -> Option<Pose> {
        self.backdrop.as_ref().filter(|_| self.has_world)?.rests()
    }

    /// Draws `scene`, with a `world` of these things behind it or its background alone, into the window, now of
    /// `size`, for its next refresh, and calls `shows` just before the desktop is given it. False if it
    /// did not show, as in a window that is minimised: whoever draws only what changed is to draw it
    /// again.
    pub fn draw(
        &mut self,
        size: [u32; 2],
        scene: &Scene,
        world: Option<&Things>,
        mut shows: impl FnMut(),
    ) -> Result<bool> {
        if self.surface == vk::SurfaceKHR::null() {
            return Ok(false);
        }
        let things = world.filter(|_| self.draws_worlds);
        self.has_world = things.is_some();
        // Once more if the window changed since the swapchain was made.
        for _ in 0..2 {
            if self.size != Some(size) && !self.resize(size)? {
                return Ok(false);
            }
            // SAFETY: valid handles and structures, as in `Gpu::open`. The semaphore that the
            // image gives up is not in use: its last frame waited for it, and this one is recorded
            // once that is drawn.
            let shown = unsafe {
                let acquired = self.swapchains.acquire_next_image(
                    self.swapchain,
                    FREE.as_nanos() as u64,
                    self.next,
                    vk::Fence::null(),
                );
                let (index, changed) = match acquired {
                    Ok(acquired) => acquired,
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                        self.size = None;
                        continue;
                    }
                    Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(false),
                    Err(e) => return Err(failed("asking for an image of the window")(e)),
                };
                let (target, free) = &mut self.images[index as usize];
                mem::swap(free, &mut self.next);
                let (layout, family) = (vk::ImageLayout::PRESENT_SRC_KHR, self.gpu.family);
                if let Some(things) = things
                    && self.backdrop.is_none()
                {
                    self.backdrop = Some(Backdrop::begin(&self.gpu, things));
                }
                let world = self.backdrop.as_mut().and_then(|backdrop| backdrop.world(things));
                self.gpu.record(target, scene, world, layout, family)?;
                self.gpu.submit(target, slice::from_ref(free))?;
                let present = vk::PresentInfoKHR::default()
                    .wait_semaphores(slice::from_ref(&target.shown))
                    .swapchains(slice::from_ref(&self.swapchain))
                    .image_indices(slice::from_ref(&index));
                shows();
                self.swapchains.queue_present(self.gpu.queue, &present).map(|late| changed || late)
            };
            match shown {
                Ok(late) => {
                    if due(&mut self.late, late) {
                        self.size = None;
                    }
                }
                // The desktop did not take it.
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.size = None;
                    continue;
                }
                Err(e) => return Err(failed("showing a frame")(e)),
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Makes the swapchain anew, for a window of `size`: false if it has none to show in.
    fn resize(&mut self, size: [u32; 2]) -> Result<bool> {
        let device = &self.gpu.device;
        // SAFETY: valid handles and structures, as in `Gpu::open`; what is destroyed is no
        // longer in use once the GPU has done all it was given.
        unsafe {
            let able = self
                .surfaces
                .get_physical_device_surface_capabilities(self.physical, self.surface)
                .map_err(failed("asking what the window can show"))?;
            // As the desktop has it, unless it goes by what is drawn.
            let extent = match able.current_extent {
                vk::Extent2D { width: u32::MAX, .. } => vk::Extent2D {
                    width: size[0].clamp(able.min_image_extent.width, able.max_image_extent.width),
                    height: size[1].clamp(able.min_image_extent.height, able.max_image_extent.height),
                },
                current => current,
            };
            if size.contains(&0) || extent.width == 0 || extent.height == 0 {
                return Ok(false);
            }
            device.device_wait_idle().map_err(failed("waiting for the GPU"))?;
            // One to draw into while the desktop holds the rest.
            let most = if able.max_image_count == 0 { u32::MAX } else { able.max_image_count };
            // It is drawn upright, and the system turns it for a screen that is not, where it can.
            let upright = vk::SurfaceTransformFlagsKHR::IDENTITY;
            let transform = if able.supported_transforms.contains(upright) { upright } else { able.current_transform };
            // Else the window itself says whether it is opaque.
            let opaque = vk::CompositeAlphaFlagsKHR::OPAQUE;
            let alpha = if able.supported_composite_alpha.contains(opaque) {
                opaque
            } else {
                vk::CompositeAlphaFlagsKHR::INHERIT
            };
            let info = vk::SwapchainCreateInfoKHR::default()
                .surface(self.surface)
                .min_image_count((able.min_image_count + 1).min(most))
                .image_format(self.gpu.format)
                .image_color_space(COLORS)
                .image_extent(extent)
                .image_array_layers(1)
                .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                .pre_transform(transform)
                .composite_alpha(alpha)
                .present_mode(vk::PresentModeKHR::FIFO)
                .clipped(true)
                .old_swapchain(self.swapchain);
            // Should anything fail from here on, the next frame makes it all anew.
            self.size = None;
            let made = self.swapchains.create_swapchain(&info, None).map_err(failed("making the window's images"))?;
            self.swapchains.destroy_swapchain(mem::replace(&mut self.swapchain, made), None);
            let images = self.swapchains.get_swapchain_images(made).map_err(failed("listing the window's images"))?;
            // What the images need whatever their size is kept.
            for (nth, &image) in images.iter().enumerate() {
                let canvas = self.gpu.canvas_on(image, extent)?;
                match self.images.get_mut(nth) {
                    Some((target, _)) => self.gpu.destroy(mem::replace(&mut target.canvas, canvas)),
                    None => {
                        let target = self.gpu.target_on(canvas, &vk::SemaphoreCreateInfo::default())?;
                        self.images.push((target, self.gpu.semaphore()?));
                    }
                }
            }
            for (target, _) in self.images.drain(images.len()..) {
                self.gpu.destroy(target.canvas);
            }
        }
        self.size = Some(size);
        Ok(true)
    }
}

/// What the images of a window are that `offers` these, if any that is drawn into.
fn format(offers: &[vk::SurfaceFormatKHR]) -> Option<vk::Format> {
    FORMATS.into_iter().find(|&format| offers.contains(&vk::SurfaceFormatKHR { format, color_space: COLORS }))
}

/// Whether a new swapchain is due, as one is `late` that `was` so or not at the last frame. One no better than the
/// last stays: on a screen that is turned, none is better.
fn due(was: &mut bool, late: bool) -> bool {
    !mem::replace(was, late) && late
}

impl Drop for Window {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Gpu {
    fn semaphore(&self) -> Result<vk::Semaphore> {
        // SAFETY: valid handles and structures, as in `open`.
        unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
            .map_err(failed("creating a semaphore"))
    }

    /// Destroys `canvas`, but for its image, which is its swapchain's.
    ///
    /// # Safety
    /// It is of `device`, and not in use.
    unsafe fn destroy(&self, Canvas { views, depth: (depth, memory), framebuffer, .. }: Canvas) {
        // SAFETY: as the caller ensures.
        unsafe {
            self.device.destroy_framebuffer(framebuffer, None);
            views.into_iter().for_each(|view| self.device.destroy_image_view(view, None));
            self.device.destroy_image(depth, None);
            self.device.free_memory(memory, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::ext;
    use glasses::Quat;

    use crate::scene::PANELS;

    /// A swapchain that is late is made anew once, and again only after one that was not.
    #[test]
    fn a_late_swapchain_is_made_anew() {
        let mut was = false;
        let anew = [false, true, true, true, false, true].map(|late| due(&mut was, late));
        assert_eq!(anew, [false, true, false, false, false, true]);
    }

    /// The display's own format goes before a phone's, and one with other colours is none.
    #[test]
    fn a_window_has_a_format() {
        let of = |color_space| move |format| vk::SurfaceFormatKHR { format, color_space };
        let [phone, desktop] = [FORMATS[1], FORMATS[0]];
        assert!(format(&[phone, desktop].map(of(COLORS))) == Some(desktop));
        assert!(format(&[vk::Format::R5G6B5_UNORM_PACK16, phone].map(of(COLORS))) == Some(phone));
        assert!(format(&[phone, desktop].map(of(vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT))).is_none());
    }

    /// A window goes on as it is resized and minimised, as its surface and as a world comes and goes. On a surface
    /// that needs no desktop, and through the system's driver.
    #[test]
    #[ignore = "draws with the host's GPU"]
    fn a_window_changes_its_size() {
        // SAFETY: a valid structure; and what is given has the extension.
        let surface = |entry: &ash::Entry, instance: &ash::Instance| unsafe {
            ext::headless_surface::Instance::new(entry, instance).create_headless_surface(&Default::default(), None)
        };
        // SAFETY: a Vulkan loader, or driver, runs no code at its load that the process must
        // prepare for; and the names are its extensions'.
        let mut window = unsafe {
            let names = [khr::surface::NAME.as_ptr(), ext::headless_surface::NAME.as_ptr()];
            Window::open(ash::Entry::load().unwrap(), &names, surface, &panels::ATLAS).unwrap()
        };
        let nothing = [const { None }; PANELS];
        let scene = Scene::new(Duration::ZERO, Quat::IDENTITY, 1.0, None, &nothing);
        for (size, shows) in [([640, 480], true), ([0, 0], false), ([800, 600], true), ([64, 900], true)] {
            for _ in 0..5 {
                let mut told = false;
                assert_eq!(window.draw(size, &scene, None, || told = true).unwrap(), shows, "{size:?}");
                assert_eq!(told, shows);
            }
        }
        assert_eq!(window.again(), None);
        let things = Things::default();
        for world in [Some(&things), None].repeat(10) {
            assert!(window.draw([640, 480], &scene, world, || ()).unwrap());
            assert_eq!(window.again().is_some(), world.is_some());
        }
        for _ in 0..3 {
            window.leave();
            assert!(!window.draw([640, 480], &scene, Some(&things), || ()).unwrap());
            // SAFETY: the surface is of no window.
            unsafe { window.come_back(surface) }.unwrap();
            assert!(window.draw([640, 480], &scene, Some(&things), || ()).unwrap());
        }
    }
}
