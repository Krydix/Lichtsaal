use super::*;

#[test]
fn validate_wgsl_and_translate_to_metal() {
    let module = naga::front::wgsl::parse_str(SHADER).unwrap();
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .unwrap();
    let (source, translation) =
        naga::back::msl::write_string(&module, &info, &Default::default(), &Default::default()).unwrap();
    assert_eq!(translation.entry_point_names.len(), 4);
    for name in translation.entry_point_names {
        assert!(source.contains(&name.unwrap()));
    }
}

#[test]
#[ignore = "requires a wgpu adapter, including software Vulkan"]
fn rendered_pixels_have_correct_orientation_luminance_chroma_and_alpha() {
    use wgpu::*;
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    println!("Offscreen adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let compositor = Compositor::new(&device);
    let texture = |size, format, usage| {
        device.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let src = texture(
        4,
        TextureFormat::Bgra8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    // Left to right, top to bottom: red, blue, white, and a 2x2 checker.
    let colors = [[0u8, 0, 255, 0], [255, 0, 0, 1], [255, 255, 255, 42], [0, 0, 0, 0]];
    let indices = [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 0, 1, 2, 2, 1, 0];
    let pixels = indices.map(|i| colors[i]);
    queue.write_texture(
        src.as_image_copy(),
        pixels.as_flattened(),
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16),
            rows_per_image: None,
        },
        src.size(),
    );
    let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
    let bgra = texture(4, TextureFormat::Bgra8Unorm, usage);
    let y = texture(4, TextureFormat::R8Unorm, usage);
    let uv = texture(2, TextureFormat::Rg8Unorm, usage);
    let view = |t: &Texture| t.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    compositor.encode(&device, &mut encoder, &view(&src), Target::Bgra(&view(&bgra)));
    compositor.encode(
        &device,
        &mut encoder,
        &view(&src),
        Target::Nv12 {
            y: &view(&y),
            uv: &view(&uv),
        },
    );
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 2560,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for (offset, t) in [(0, &bgra), (1024, &y), (2048, &uv)] {
        encoder.copy_texture_to_buffer(
            t.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
    }
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let close = |v: u8, expected: u8| assert!(v.abs_diff(expected) <= 1, "{v} expected {expected}");
    for (i, pixel) in pixels.iter().enumerate() {
        let start = (i / 4) * 256 + (i % 4) * 4;
        assert_eq!(&data[start..start + 3], &pixel[..3]);
        assert_eq!(data[start + 3], 255);
        close(data[1024 + (i / 4) * 256 + i % 4], [76, 29, 255, 0][indices[i]]);
    }
    for (i, [u, v]) in [[84, 255], [255, 107], [128, 128], [170, 181]].into_iter().enumerate() {
        let start = 2048 + (i / 2) * 256 + (i % 2) * 2;
        close(data[start], u);
        close(data[start + 1], v);
    }
}
