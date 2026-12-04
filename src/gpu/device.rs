//! The Vulkan instance and device, shared by every window.

use std::ffi::{CStr, c_char};
use std::rc::Rc;

use ash::vk;

use super::syncobj::Card;

pub struct Gpu {
    _entry: ash::Entry,
    pub instance: ash::Instance,
    pub pdev: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    /// What handing pictures to others and taking theirs takes (dmabufs,
    /// sync files, the render node): always there on a device made for
    /// windows (`Gpu::for_windows`), and on one for pictures alone where
    /// it has what that needs.
    pub export: Option<Export>,
    /// Its render node, as a `dev_t`, where it has one.
    pub render_node: Option<u64>,
}

/// The device's side of handing windows' pictures to the compositor: its
/// images given as dmabufs, its submissions as sync files, and its render
/// node, which the timelines that say when a buffer is drawn and let go
/// of are on.
pub struct Export {
    pub memory_fd: ash::khr::external_memory_fd::Device,
    pub semaphore_fd: ash::khr::external_semaphore_fd::Device,
    pub modifiers: ash::ext::image_drm_format_modifier::Device,
    pub card: Rc<Card>,
}

/// What a device must have to hand windows' pictures to the compositor.
/// oriel-ui is for oriel on a GPU, so a device without them is not taken,
/// and there is no other way to show a window (no shared memory, no
/// swapchain).
const EXPORT_EXTENSIONS: [&CStr; 6] = [
    ash::ext::image_drm_format_modifier::NAME,
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::khr::external_semaphore_fd::NAME,
    ash::ext::physical_device_drm::NAME,
    ash::ext::queue_family_foreign::NAME,
];

/// A buffer the CPU writes and the GPU reads, mapped for as long as it lives.
pub struct HostBuffer {
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    pub ptr: *mut u8,
    pub size: u64,
}

const VALIDATION: &CStr = c"VK_LAYER_KHRONOS_validation";

fn has_extension(exts: &[vk::ExtensionProperties], name: &CStr) -> bool {
    exts.iter()
        .any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == name))
}

/// The device numbers of a device's primary and render nodes, as
/// `VK_EXT_physical_device_drm` tells them; `None` without one.
fn drm_nodes(instance: &ash::Instance, pdev: vk::PhysicalDevice) -> [Option<(u32, u32)>; 2] {
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
    unsafe { instance.get_physical_device_properties2(pdev, &mut props) };
    let node =
        |has: u32, major: i64, minor: i64| (has != 0).then_some((major as u32, minor as u32));
    [
        node(drm.has_primary, drm.primary_major, drm.primary_minor),
        node(drm.has_render, drm.render_major, drm.render_minor),
    ]
}

impl Gpu {
    /// A device for pictures that are read back (`Offscreen`): any that
    /// draws will do, and nothing is asked of it for windows.
    /// `ORIEL_UI_GPU`, if set, picks the device whose name contains it
    /// (e.g. `llvmpipe`). `ORIEL_UI_VALIDATE=1` turns the validation
    /// layer on.
    pub fn new() -> crate::Result<Self> {
        Self::create(None)
    }

    /// A device for windows, whose pictures it hands to the compositor as
    /// dmabufs: the one the compositor draws with (`main`, the device
    /// number linux-dmabuf's feedback tells), unless `ORIEL_UI_GPU` picks
    /// another, and one that can export what it draws.
    pub fn for_windows(main: u64) -> crate::Result<Self> {
        Self::create(Some(main))
    }

    fn create(windows: Option<u64>) -> crate::Result<Self> {
        let entry = unsafe { ash::Entry::load() }.map_err(crate::Error::Loader)?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"oriel-ui")
            .api_version(vk::API_VERSION_1_3);
        let want_validation = std::env::var_os("ORIEL_UI_VALIDATE").is_some_and(|v| v == "1");
        let layers: Vec<*const c_char> = if want_validation
            && unsafe { entry.enumerate_instance_layer_properties() }
                .unwrap_or_default()
                .iter()
                .any(|l| l.layer_name_as_c_str().is_ok_and(|n| n == VALIDATION))
        {
            vec![VALIDATION.as_ptr()]
        } else {
            if want_validation {
                log::warn!("the Vulkan validation layer is not installed");
            }
            Vec::new()
        };
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&app)
                    .enabled_layer_names(&layers),
                None,
            )
        }
        .map_err(crate::Error::vk("vkCreateInstance"))?;

        let wanted = std::env::var("ORIEL_UI_GPU").ok();
        let mut best: Option<(i32, vk::PhysicalDevice, u32, bool)> = None;
        for pdev in unsafe { instance.enumerate_physical_devices() }? {
            let props = unsafe { instance.get_physical_device_properties(pdev) };
            let name = props
                .device_name_as_c_str()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if wanted.as_deref().is_some_and(|w| !name.contains(w)) {
                continue;
            }
            if props.api_version < vk::API_VERSION_1_3 {
                log::debug!("skipping {name}: Vulkan 1.3 is needed");
                continue;
            }
            let exts = unsafe { instance.enumerate_device_extension_properties(pdev) }?;
            let lacking = EXPORT_EXTENSIONS.iter().find(|e| !has_extension(&exts, e));
            if windows.is_some()
                && let Some(lacking) = lacking
            {
                log::debug!("skipping {name}: it has no {lacking:?}");
                continue;
            }
            let families = unsafe { instance.get_physical_device_queue_family_properties(pdev) };
            let family = (0..families.len() as u32).find(|&i| {
                families[i as usize]
                    .queue_flags
                    .contains(vk::QueueFlags::GRAPHICS)
            });
            let Some(family) = family else {
                log::debug!("skipping {name}: it cannot draw");
                continue;
            };
            let mut score = match props.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 3,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
                vk::PhysicalDeviceType::CPU => 0,
                _ => 1,
            };
            // The compositor's own device before any other, so that what
            // is handed to it needs no copying between GPUs.
            if let Some(main) = windows
                && drm_nodes(&instance, pdev)
                    .into_iter()
                    .flatten()
                    .any(|(major, minor)| rustix::fs::makedev(major, minor) == main)
            {
                score += 10;
            }
            if best.is_none_or(|(s, ..)| score > s) {
                best = Some((score, pdev, family, lacking.is_none()));
            }
        }
        let Some((_, pdev, queue_family, exports)) = best else {
            unsafe { instance.destroy_instance(None) };
            return Err(crate::Error::missing(match windows {
                Some(_) => {
                    "no Vulkan 1.3 device can hand what it draws to the compositor \
                     (it needs VK_EXT_image_drm_format_modifier, VK_KHR_external_memory_fd, \
                     VK_EXT_external_memory_dma_buf, VK_KHR_external_semaphore_fd, \
                     VK_EXT_physical_device_drm and VK_EXT_queue_family_foreign)"
                }
                None => "there is no Vulkan 1.3 device to draw with",
            }));
        };

        let mut f13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        // Images are one array of textures, indexed per instance.
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default()
            .descriptor_binding_partially_bound(true)
            .shader_sampled_image_array_non_uniform_indexing(true);
        let prio = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&prio)];
        // A device for pictures alone takes them where it has them, so
        // that what it draws can be given dmabufs too.
        let dev_exts: Vec<*const c_char> = match exports {
            true => EXPORT_EXTENSIONS.iter().map(|e| e.as_ptr()).collect(),
            false => Vec::new(),
        };
        let device = unsafe {
            instance.create_device(
                pdev,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&dev_exts)
                    .push_next(&mut f13)
                    .push_next(&mut f12),
                None,
            )
        }
        .map_err(crate::Error::vk("vkCreateDevice"))?;
        let render = drm_nodes(&instance, pdev)[1];
        let export = match exports {
            true => {
                let card = match render {
                    Some((major, minor)) => Card::open(major, minor),
                    None => Err(crate::Error::missing("the GPU has no render node")),
                };
                match card {
                    Ok(card) => Some(Export {
                        memory_fd: ash::khr::external_memory_fd::Device::new(&instance, &device),
                        semaphore_fd: ash::khr::external_semaphore_fd::Device::new(
                            &instance, &device,
                        ),
                        modifiers: ash::ext::image_drm_format_modifier::Device::new(
                            &instance, &device,
                        ),
                        card,
                    }),
                    // Pictures alone are drawn all the same.
                    Err(_) if windows.is_none() => None,
                    Err(e) => {
                        unsafe {
                            device.destroy_device(None);
                            instance.destroy_instance(None);
                        }
                        return Err(e);
                    }
                }
            }
            false => None,
        };
        let props = unsafe { instance.get_physical_device_properties(pdev) };
        log::info!(
            "drawing with {}",
            props
                .device_name_as_c_str()
                .unwrap_or_default()
                .to_string_lossy()
        );
        Ok(Self {
            queue: unsafe { device.get_device_queue(queue_family, 0) },
            mem_props: unsafe { instance.get_physical_device_memory_properties(pdev) },
            _entry: entry,
            instance,
            pdev,
            device,
            queue_family,
            export,
            render_node: render.map(|(major, minor)| rustix::fs::makedev(major, minor)),
        })
    }

    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> crate::Result<u32> {
        let types = &self.mem_props.memory_types[..self.mem_props.memory_type_count as usize];
        (0..types.len() as u32)
            .find(|&i| bits & (1 << i) != 0 && types[i as usize].property_flags.contains(flags))
            .ok_or_else(|| crate::Error::missing("no suitable memory type"))
    }

    pub fn host_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> crate::Result<HostBuffer> {
        let d = &self.device;
        unsafe {
            let buffer = d.create_buffer(
                &vk::BufferCreateInfo::default().size(size).usage(usage),
                None,
            )?;
            let req = d.get_buffer_memory_requirements(buffer);
            let memory = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(self.memory_type(
                        req.memory_type_bits,
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )?),
                None,
            )?;
            d.bind_buffer_memory(buffer, memory, 0)?;
            let ptr = d.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? as *mut u8;
            Ok(HostBuffer {
                buffer,
                memory,
                ptr,
                size,
            })
        }
    }
}

impl HostBuffer {
    pub fn destroy(&self, gpu: &Gpu) {
        unsafe {
            gpu.device.destroy_buffer(self.buffer, None);
            gpu.device.free_memory(self.memory, None);
        }
    }

    /// Copies `data` in at `offset` bytes; it must fit.
    pub fn write<T: Copy>(&self, offset: u64, data: &[T]) {
        let bytes = std::mem::size_of_val(data) as u64;
        assert!(offset + bytes <= self.size);
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr() as *const u8,
                self.ptr.add(offset as usize),
                bytes as usize,
            );
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
