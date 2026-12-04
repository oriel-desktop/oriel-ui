//! A 3D cube drawn on the GPU into two `DmabufImage`s in turn, shown by
//! an `ExternalTexture` with no copy: while one is sampled, the other is
//! idle and takes the next frame; scrolled out of sight, nothing is drawn.
//! Drag the picture to turn the cube by hand.
//! `cargo run --example cube`

use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};

use ash::vk;
use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);

/// Logical width and height of the picture, in logical pixels.
const BOX: f32 = 240.0;

const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;

/// One quad in clip space (`TRIANGLE_STRIP`: 0, 1, 3, 2) and its color.
#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    p01: [f32; 4],
    p23: [f32; 4],
    color: [f32; 4],
}

// #version 450
// layout(push_constant) uniform Push { vec4 p01; vec4 p23; vec4 color; } push;
// void main() {
//     vec2 pos = gl_VertexIndex == 0 ? push.p01.xy
//              : gl_VertexIndex == 1 ? push.p01.zw
//              : gl_VertexIndex == 2 ? push.p23.xy
//              : push.p23.zw;
//     gl_Position = vec4(pos, 0.0, 1.0);
// }
const VERT_SPV: &[u32] = &[
    0x07230203, 0x00010600, 0x000d000b, 0x00000048, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0008000f, 0x00000000, 0x00000004, 0x6e69616d, 0x00000000, 0x0000000c, 0x00000017, 0x0000003c,
    0x00040047, 0x0000000c, 0x0000000b, 0x0000002a, 0x00030047, 0x00000015, 0x00000002, 0x00050048,
    0x00000015, 0x00000000, 0x00000023, 0x00000000, 0x00050048, 0x00000015, 0x00000001, 0x00000023,
    0x00000010, 0x00050048, 0x00000015, 0x00000002, 0x00000023, 0x00000020, 0x00030047, 0x0000003a,
    0x00000002, 0x00050048, 0x0000003a, 0x00000000, 0x0000000b, 0x00000000, 0x00050048, 0x0000003a,
    0x00000001, 0x0000000b, 0x00000001, 0x00050048, 0x0000003a, 0x00000002, 0x0000000b, 0x00000003,
    0x00050048, 0x0000003a, 0x00000003, 0x0000000b, 0x00000004, 0x00020013, 0x00000002, 0x00030021,
    0x00000003, 0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006,
    0x00000002, 0x00040015, 0x0000000a, 0x00000020, 0x00000001, 0x00040020, 0x0000000b, 0x00000001,
    0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x00000001, 0x0004002b, 0x0000000a, 0x0000000e,
    0x00000000, 0x00020014, 0x0000000f, 0x00040017, 0x00000014, 0x00000006, 0x00000004, 0x0005001e,
    0x00000015, 0x00000014, 0x00000014, 0x00000014, 0x00040020, 0x00000016, 0x00000009, 0x00000015,
    0x0004003b, 0x00000016, 0x00000017, 0x00000009, 0x00040020, 0x00000018, 0x00000009, 0x00000014,
    0x0004002b, 0x0000000a, 0x0000001e, 0x00000001, 0x0004002b, 0x0000000a, 0x00000028, 0x00000002,
    0x00040015, 0x00000037, 0x00000020, 0x00000000, 0x0004002b, 0x00000037, 0x00000038, 0x00000001,
    0x0004001c, 0x00000039, 0x00000006, 0x00000038, 0x0006001e, 0x0000003a, 0x00000014, 0x00000006,
    0x00000039, 0x00000039, 0x00040020, 0x0000003b, 0x00000003, 0x0000003a, 0x0004003b, 0x0000003b,
    0x0000003c, 0x00000003, 0x0004002b, 0x00000006, 0x0000003e, 0x00000000, 0x0004002b, 0x00000006,
    0x0000003f, 0x3f800000, 0x00040020, 0x00000043, 0x00000003, 0x00000014, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003d, 0x0000000a, 0x0000000d,
    0x0000000c, 0x000500aa, 0x0000000f, 0x00000010, 0x0000000d, 0x0000000e, 0x000300f7, 0x00000013,
    0x00000000, 0x000400fa, 0x00000010, 0x00000012, 0x0000001c, 0x000200f8, 0x00000012, 0x00050041,
    0x00000018, 0x00000019, 0x00000017, 0x0000000e, 0x0004003d, 0x00000014, 0x0000001a, 0x00000019,
    0x0007004f, 0x00000007, 0x0000001b, 0x0000001a, 0x0000001a, 0x00000000, 0x00000001, 0x000200f9,
    0x00000013, 0x000200f8, 0x0000001c, 0x000500aa, 0x0000000f, 0x0000001f, 0x0000000d, 0x0000001e,
    0x000300f7, 0x00000022, 0x00000000, 0x000400fa, 0x0000001f, 0x00000021, 0x00000026, 0x000200f8,
    0x00000021, 0x00050041, 0x00000018, 0x00000023, 0x00000017, 0x0000000e, 0x0004003d, 0x00000014,
    0x00000024, 0x00000023, 0x0007004f, 0x00000007, 0x00000025, 0x00000024, 0x00000024, 0x00000002,
    0x00000003, 0x000200f9, 0x00000022, 0x000200f8, 0x00000026, 0x000500aa, 0x0000000f, 0x00000029,
    0x0000000d, 0x00000028, 0x000300f7, 0x0000002c, 0x00000000, 0x000400fa, 0x00000029, 0x0000002b,
    0x00000030, 0x000200f8, 0x0000002b, 0x00050041, 0x00000018, 0x0000002d, 0x00000017, 0x0000001e,
    0x0004003d, 0x00000014, 0x0000002e, 0x0000002d, 0x0007004f, 0x00000007, 0x0000002f, 0x0000002e,
    0x0000002e, 0x00000000, 0x00000001, 0x000200f9, 0x0000002c, 0x000200f8, 0x00000030, 0x00050041,
    0x00000018, 0x00000031, 0x00000017, 0x0000001e, 0x0004003d, 0x00000014, 0x00000032, 0x00000031,
    0x0007004f, 0x00000007, 0x00000033, 0x00000032, 0x00000032, 0x00000002, 0x00000003, 0x000200f9,
    0x0000002c, 0x000200f8, 0x0000002c, 0x000700f5, 0x00000007, 0x00000045, 0x0000002f, 0x0000002b,
    0x00000033, 0x00000030, 0x000200f9, 0x00000022, 0x000200f8, 0x00000022, 0x000700f5, 0x00000007,
    0x00000046, 0x00000025, 0x00000021, 0x00000045, 0x0000002c, 0x000200f9, 0x00000013, 0x000200f8,
    0x00000013, 0x000700f5, 0x00000007, 0x00000047, 0x0000001b, 0x00000012, 0x00000046, 0x00000022,
    0x00050051, 0x00000006, 0x00000040, 0x00000047, 0x00000000, 0x00050051, 0x00000006, 0x00000041,
    0x00000047, 0x00000001, 0x00070050, 0x00000014, 0x00000042, 0x00000040, 0x00000041, 0x0000003e,
    0x0000003f, 0x00050041, 0x00000043, 0x00000044, 0x0000003c, 0x0000000e, 0x0003003e, 0x00000044,
    0x00000042, 0x000100fd, 0x00010038,
];

// #version 450
// layout(push_constant) uniform Push { vec4 p01; vec4 p23; vec4 color; } push;
// layout(location = 0) out vec4 out_color;
// void main() { out_color = push.color; }
const FRAG_SPV: &[u32] = &[
    0x07230203, 0x00010600, 0x000d000b, 0x00000012, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0007000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x0000000c, 0x00030010,
    0x00000004, 0x00000007, 0x00040047, 0x00000009, 0x0000001e, 0x00000000, 0x00030047, 0x0000000a,
    0x00000002, 0x00050048, 0x0000000a, 0x00000000, 0x00000023, 0x00000000, 0x00050048, 0x0000000a,
    0x00000001, 0x00000023, 0x00000010, 0x00050048, 0x0000000a, 0x00000002, 0x00000023, 0x00000020,
    0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00030016, 0x00000006, 0x00000020,
    0x00040017, 0x00000007, 0x00000006, 0x00000004, 0x00040020, 0x00000008, 0x00000003, 0x00000007,
    0x0004003b, 0x00000008, 0x00000009, 0x00000003, 0x0005001e, 0x0000000a, 0x00000007, 0x00000007,
    0x00000007, 0x00040020, 0x0000000b, 0x00000009, 0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c,
    0x00000009, 0x00040015, 0x0000000d, 0x00000020, 0x00000001, 0x0004002b, 0x0000000d, 0x0000000e,
    0x00000002, 0x00040020, 0x0000000f, 0x00000009, 0x00000007, 0x00050036, 0x00000002, 0x00000004,
    0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x00050041, 0x0000000f, 0x00000010, 0x0000000c,
    0x0000000e, 0x0004003d, 0x00000007, 0x00000011, 0x00000010, 0x0003003e, 0x00000009, 0x00000011,
    0x000100fd, 0x00010038,
];

const VERTICES: [[f32; 3]; 8] = [
    [-1.0, -1.0, -1.0],
    [1.0, -1.0, -1.0],
    [1.0, 1.0, -1.0],
    [-1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [1.0, -1.0, 1.0],
    [1.0, 1.0, 1.0],
    [-1.0, 1.0, 1.0],
];

/// Each face of the cube: its four corners (CCW from outside), its outward
/// normal, and its base color (sRGB).
const FACES: [([usize; 4], [f32; 3], [f32; 3]); 6] = [
    ([4, 5, 6, 7], [0.0, 0.0, 1.0], [0.537, 0.706, 0.980]),
    ([1, 0, 3, 2], [0.0, 0.0, -1.0], [0.953, 0.545, 0.659]),
    ([5, 1, 2, 6], [1.0, 0.0, 0.0], [0.651, 0.890, 0.631]),
    ([0, 4, 7, 3], [-1.0, 0.0, 0.0], [0.980, 0.702, 0.529]),
    ([7, 6, 2, 3], [0.0, 1.0, 0.0], [0.796, 0.651, 0.969]),
    ([0, 1, 5, 4], [0.0, -1.0, 0.0], [0.976, 0.886, 0.686]),
];

fn rotate([x, y, z]: [f32; 3], rx: f32, ry: f32) -> [f32; 3] {
    let (sy, cy) = ry.sin_cos();
    let (x, z) = (cy * x + sy * z, -sy * x + cy * z);
    let (sx, cx) = rx.sin_cos();
    [x, cx * y - sx * z, sx * y + cx * z]
}

fn project([x, y, z]: [f32; 3]) -> [f32; 2] {
    let d = 4.2 - z;
    [x * 1.85 / d, y * 1.85 / d]
}

/// The front-facing faces of the cube at `(rx, ry)`, ready to draw.
fn visible_faces(rx: f32, ry: f32) -> Vec<Push> {
    let pts = VERTICES.map(|v| project(rotate(v, rx, ry)));
    let light = [0.42f32, -0.62, 0.66];
    let mut out = Vec::with_capacity(3);
    for (idx, normal, rgb) in FACES {
        let [p0, p1, p2, p3] = idx.map(|i| pts[i]);
        let cross = (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0]);
        if cross <= 0.0 {
            continue;
        }
        let n = rotate(normal, rx, ry);
        let diff = (n[0] * light[0] + n[1] * light[1] + n[2] * light[2]).max(0.0);
        let shade = 0.35 + 0.65 * diff;
        out.push(Push {
            p01: [p0[0], p0[1], p1[0], p1[1]],
            p23: [p3[0], p3[1], p2[0], p2[1]],
            color: [rgb[0] * shade, rgb[1] * shade, rgb[2] * shade, 1.0],
        });
    }
    out
}

/// One `DmabufImage` and the Vulkan image imported from it to draw into.
struct Slot {
    dmabuf: DmabufImage,
    idle: Memo<bool>,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

/// A small Vulkan setup on the library's GPU that draws the cube into a
/// pair of `DmabufImage`s, resolved from a multisampled color image.
struct CubeRenderer {
    generation: u64,
    side: u32,
    _entry: ash::Entry,
    instance: ash::Instance,
    device: ash::Device,
    queue: vk::Queue,
    queue_family: u32,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    msaa: Option<(vk::Image, vk::DeviceMemory, vk::ImageView)>,
    slots: [Slot; 2],
}

impl CubeRenderer {
    fn new(info: &GpuInfo, side: u32) -> Option<Self> {
        unsafe {
            let entry = ash::Entry::load().ok()?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
            let instance = entry
                .create_instance(
                    &vk::InstanceCreateInfo::default().application_info(&app),
                    None,
                )
                .ok()?;
            let (pdev, queue_family) = find_device(&instance, info.device)?;

            let offered = info.formats.iter().find(|f| f.fourcc == ARGB8888)?;
            let modifiers = drawable_modifiers(&instance, pdev, &offered.modifiers);
            if modifiers.is_empty() {
                instance.destroy_instance(None);
                return None;
            }
            let format = [DmabufFormat::new(ARGB8888, modifiers)];
            let d0 = alloc_dmabuf((side, side), &format).ok()?;
            let d1 = alloc_dmabuf((side, side), &format).ok()?;

            let counts = instance
                .get_physical_device_properties(pdev)
                .limits
                .framebuffer_color_sample_counts;
            let samples = [
                vk::SampleCountFlags::TYPE_8,
                vk::SampleCountFlags::TYPE_4,
                vk::SampleCountFlags::TYPE_2,
            ]
            .into_iter()
            .find(|&s| counts.contains(s))
            .unwrap_or(vk::SampleCountFlags::TYPE_1);

            let mut f13 = vk::PhysicalDeviceVulkan13Features::default()
                .dynamic_rendering(true)
                .synchronization2(true);
            let prio = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(queue_family)
                .queue_priorities(&prio)];
            let exts = [
                ash::ext::image_drm_format_modifier::NAME.as_ptr(),
                ash::khr::external_memory_fd::NAME.as_ptr(),
                ash::ext::external_memory_dma_buf::NAME.as_ptr(),
                ash::ext::queue_family_foreign::NAME.as_ptr(),
            ];
            let device = instance
                .create_device(
                    pdev,
                    &vk::DeviceCreateInfo::default()
                        .queue_create_infos(&queues)
                        .enabled_extension_names(&exts)
                        .push_next(&mut f13),
                    None,
                )
                .ok()?;
            let queue = device.get_device_queue(queue_family, 0);
            let mem_props = instance.get_physical_device_memory_properties(pdev);
            let ext_fd = ash::khr::external_memory_fd::Device::new(&instance, &device);

            let s0 = import_slot(&device, &ext_fd, &mem_props, d0)?;
            let s1 = import_slot(&device, &ext_fd, &mem_props, d1)?;
            let msaa = if samples != vk::SampleCountFlags::TYPE_1 {
                Some(make_msaa(&device, &mem_props, side, samples)?)
            } else {
                None
            };

            let pool = device
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                        .queue_family_index(queue_family),
                    None,
                )
                .ok()?;
            let cmd = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .ok()?[0];
            let fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .ok()?;
            let (layout, pipeline) = make_pipeline(&device, samples)?;

            Some(Self {
                generation: info.generation,
                side,
                _entry: entry,
                instance,
                device,
                queue,
                queue_family,
                pool,
                cmd,
                fence,
                layout,
                pipeline,
                msaa,
                slots: [s0, s1],
            })
        }
    }

    fn draw(&self, index: usize, rx: f32, ry: f32) {
        let d = &self.device;
        let slot = &self.slots[index];
        let side = self.side;
        let faces = visible_faces(rx, ry);
        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        unsafe {
            let _ = d.reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty());
            let _ = d.begin_command_buffer(
                self.cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            );
            let mut to_draw = vec![
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::NONE)
                    .src_access_mask(vk::AccessFlags2::NONE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                    .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .image(slot.image)
                    .subresource_range(range),
            ];
            if let Some((msaa_img, _, _)) = self.msaa {
                to_draw.push(
                    vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::NONE)
                        .src_access_mask(vk::AccessFlags2::NONE)
                        .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                        .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                        .image(msaa_img)
                        .subresource_range(range),
                );
            }
            d.cmd_pipeline_barrier2(
                self.cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&to_draw),
            );

            let area = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: side,
                    height: side,
                },
            };
            let clear = vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.145, 0.149, 0.212, 1.0],
                },
            };
            let att = [match self.msaa {
                Some((_, _, msaa_view)) => vk::RenderingAttachmentInfo::default()
                    .image_view(msaa_view)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .resolve_mode(vk::ResolveModeFlags::AVERAGE)
                    .resolve_image_view(slot.view)
                    .resolve_image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::DONT_CARE)
                    .clear_value(clear),
                None => vk::RenderingAttachmentInfo::default()
                    .image_view(slot.view)
                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .load_op(vk::AttachmentLoadOp::CLEAR)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(clear),
            }];
            d.cmd_begin_rendering(
                self.cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&att),
            );
            d.cmd_bind_pipeline(self.cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_set_viewport(
                self.cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: side as f32,
                    height: side as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(self.cmd, 0, &[area]);
            let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
            for face in &faces {
                let bytes = std::slice::from_raw_parts(
                    (face as *const Push).cast::<u8>(),
                    std::mem::size_of::<Push>(),
                );
                d.cmd_push_constants(self.cmd, self.layout, stages, 0, bytes);
                d.cmd_draw(self.cmd, 4, 1, 0, 0);
            }
            d.cmd_end_rendering(self.cmd);

            // Handed over to the foreign queue family in GENERAL layout, as
            // oriel-ui's renderer expects of a lent dmabuf.
            let to_foreign = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::NONE)
                .dst_access_mask(vk::AccessFlags2::NONE)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(self.queue_family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .image(slot.image)
                .subresource_range(range)];
            d.cmd_pipeline_barrier2(
                self.cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&to_foreign),
            );
            let _ = d.end_command_buffer(self.cmd);

            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(self.cmd)];
            let _ = d.reset_fences(&[self.fence]);
            let _ = d.queue_submit2(
                self.queue,
                &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)],
                self.fence,
            );
            let _ = d.wait_for_fences(&[self.fence], true, u64::MAX);
        }
    }
}

impl Drop for CubeRenderer {
    fn drop(&mut self) {
        let d = &self.device;
        unsafe {
            let _ = d.device_wait_idle();
            if let Some((img, mem, view)) = self.msaa.take() {
                d.destroy_image_view(view, None);
                d.destroy_image(img, None);
                d.free_memory(mem, None);
            }
            for s in &self.slots {
                d.destroy_image_view(s.view, None);
                d.destroy_image(s.image, None);
                d.free_memory(s.memory, None);
            }
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_fence(self.fence, None);
            d.destroy_command_pool(self.pool, None);
            d.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

unsafe fn make_msaa(
    device: &ash::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    side: u32,
    samples: vk::SampleCountFlags,
) -> Option<(vk::Image, vk::DeviceMemory, vk::ImageView)> {
    unsafe {
        let image = device
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(FORMAT)
                    .extent(vk::Extent3D {
                        width: side,
                        height: side,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(samples)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT),
                None,
            )
            .ok()?;
        let req = device.get_image_memory_requirements(image);
        let mtype = (0..mem_props.memory_type_count).find(|&i| {
            req.memory_type_bits & (1 << i) != 0
                && mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })?;
        let memory = match device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(mtype),
            None,
        ) {
            Ok(m) => m,
            Err(_) => {
                device.destroy_image(image, None);
                return None;
            }
        };
        device.bind_image_memory(image, memory, 0).ok()?;
        let view = device
            .create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMAT)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
                None,
            )
            .ok()?;
        Some((image, memory, view))
    }
}

unsafe fn find_device(
    instance: &ash::Instance,
    render_node: u64,
) -> Option<(vk::PhysicalDevice, u32)> {
    unsafe {
        for pdev in instance.enumerate_physical_devices().ok()? {
            let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
            let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
            instance.get_physical_device_properties2(pdev, &mut props);
            if drm.has_render == 0 {
                continue;
            }
            let dev = rustix::fs::makedev(drm.render_major as u32, drm.render_minor as u32);
            if dev != render_node {
                continue;
            }
            let families = instance.get_physical_device_queue_family_properties(pdev);
            let family = (0..families.len() as u32).find(|&i| {
                families[i as usize]
                    .queue_flags
                    .contains(vk::QueueFlags::GRAPHICS)
            })?;
            return Some((pdev, family));
        }
        None
    }
}

/// Of the modifiers `alloc_dmabuf` offers, those that can also be drawn
/// into as a color attachment on `pdev`.
unsafe fn drawable_modifiers(
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
    offered: &[u64],
) -> Vec<u64> {
    unsafe {
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        instance.get_physical_device_format_properties2(pdev, FORMAT, &mut props);
        let mut all = vec![
            vk::DrmFormatModifierPropertiesEXT::default();
            list.drm_format_modifier_count as usize
        ];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
            .drm_format_modifier_properties(&mut all);
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        instance.get_physical_device_format_properties2(pdev, FORMAT, &mut props);
        offered
            .iter()
            .copied()
            .filter(|&m| {
                all.iter().any(|p| {
                    p.drm_format_modifier == m
                        && p.drm_format_modifier_plane_count == 1
                        && p.drm_format_modifier_tiling_features
                            .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
                })
            })
            .collect()
    }
}

unsafe fn import_slot(
    device: &ash::Device,
    ext_fd: &ash::khr::external_memory_fd::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    dmabuf: DmabufImage,
) -> Option<Slot> {
    unsafe {
        let mut exported = dmabuf.dmabuf().ok()?;
        let plane = exported.planes.pop()?;
        let layout = [vk::SubresourceLayout {
            offset: plane.offset as u64,
            row_pitch: plane.stride as u64,
            ..Default::default()
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(exported.modifier)
            .plane_layouts(&layout);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image = device
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(FORMAT)
                    .extent(vk::Extent3D {
                        width: exported.size.0,
                        height: exported.size.1,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                    .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .push_next(&mut explicit)
                    .push_next(&mut external),
                None,
            )
            .ok()?;
        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        ext_fd
            .get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                plane.fd.as_raw_fd(),
                &mut fd_props,
            )
            .ok()?;
        let req = device.get_image_memory_requirements(image);
        let bits = req.memory_type_bits & fd_props.memory_type_bits;
        let mtype = (0..mem_props.memory_type_count).find(|&i| bits & (1 << i) != 0)?;
        let raw_fd = plane.fd.into_raw_fd();
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_fd);
        let memory = match device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(mtype)
                .push_next(&mut dedicated)
                .push_next(&mut import),
            None,
        ) {
            Ok(m) => m,
            Err(_) => {
                drop(OwnedFd::from_raw_fd(raw_fd));
                device.destroy_image(image, None);
                return None;
            }
        };
        device.bind_image_memory(image, memory, 0).ok()?;
        let view = device
            .create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMAT)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }),
                None,
            )
            .ok()?;
        let idle = dmabuf.idle();
        Some(Slot {
            dmabuf,
            idle,
            image,
            memory,
            view,
        })
    }
}

unsafe fn make_pipeline(
    device: &ash::Device,
    samples: vk::SampleCountFlags,
) -> Option<(vk::PipelineLayout, vk::Pipeline)> {
    unsafe {
        let vert = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(VERT_SPV), None)
            .ok()?;
        let frag = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(FRAG_SPV), None)
            .ok()?;
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .size(std::mem::size_of::<Push>() as u32)];
        let layout = device
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )
            .ok()?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag)
                .name(c"main"),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let vp = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(samples);
        let att = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&att);
        let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
        let formats = [FORMAT];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&ia)
            .viewport_state(&vp)
            .rasterization_state(&raster)
            .multisample_state(&ms)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering)];
        let pipeline = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &info, None)
            .ok()?[0];
        device.destroy_shader_module(vert, None);
        device.destroy_shader_module(frag, None);
        Some((layout, pipeline))
    }
}

fn view() -> El {
    let tex = ExternalTexture::new();
    let picture = NodeRef::new();
    let shown = picture.shown();
    let visible = move || shown.get().is_some_and(|s| s.visible);
    let angles = signal((0.45f32, 0.6f32));
    let dragging = signal(false);

    spawn_local(async move {
        let mut renderer: Option<CubeRenderer> = None;
        let mut turn = 0usize;
        loop {
            until(visible).await;
            until(|| gpu().is_some()).await;
            let Some(info) = gpu() else {
                continue;
            };
            let scale = shown.get().map_or(1.0, |s| s.scale);
            let side = ((BOX * scale).round() as u32).max(1);
            if renderer
                .as_ref()
                .is_none_or(|r| r.generation != info.generation || r.side != side)
            {
                renderer = CubeRenderer::new(&info, side);
                turn = 0;
            }
            let Some(r) = renderer.as_ref() else {
                break;
            };
            let idle = r.slots[turn].idle;
            until(move || idle.get()).await;
            let (rx, ry) = angles.get();
            r.draw(turn, rx, ry);
            tex.show(&r.slots[turn].dmabuf);
            turn ^= 1;
            if !dragging.get() {
                angles.update(|(rx, ry)| {
                    *rx += 0.012;
                    *ry += 0.019;
                });
            }
            next_frame().await;
        }
    });

    let note = move || match shown.get() {
        Some(s) if s.visible => {
            format!("showing {}×{} of it at y {}", s.clip.w, s.clip.h, s.rect.y)
        }
        Some(_) => "scrolled out of sight".into(),
        None => "not placed yet".into(),
    };
    col()
        .size(part(1.0), part(1.0))
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(12.0)
        .child(text(note))
        .child(
            scroll()
                .grow()
                .radius(8.0)
                .background(SURFACE)
                .padding(16.0)
                .items_center()
                .child(text("Drag the cube to turn it, or scroll past it."))
                .child(row().h(120.0).no_shrink())
                .child(
                    image(tex)
                        .size(BOX, BOX)
                        .radius(16.0)
                        .cursor(move || {
                            if dragging.get() {
                                Cursor::Grabbing
                            } else {
                                Cursor::Grab
                            }
                        })
                        .on_drag(move |d| match d.phase {
                            Phase::Start => dragging.set(true),
                            Phase::Update => angles.update(|(rx, ry)| {
                                *ry += d.delta.x * 0.012;
                                *rx -= d.delta.y * 0.012;
                            }),
                            Phase::End | Phase::Cancel => dragging.set(false),
                        })
                        .node_ref(picture),
                )
                .child(row().h(700.0).no_shrink()),
        )
        .any()
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui cube")
                .app_id("oriel-ui-cube")
                .size(420.0, 480.0),
            view,
        )
        .run()
}
