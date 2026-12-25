//! Describe packed BGRA and BGRX images without loading the NDI runtime.
use grafton_ndi::{BorrowedVideoFrame, PixelFormat, PlanePacking, VideoFrame, VideoSource};

struct PackedImage<'a> {
    width: usize,
    height: usize,
    has_alpha: bool,
    bytes: &'a [u8],
}

fn describe(frame: &dyn VideoSource) -> Result<PackedImage<'_>, &'static str> {
    let plane = frame.plane(0).ok_or("missing image plane")?;
    if !matches!(plane.packing(), PlanePacking::Bgra | PlanePacking::Bgrx)
        || plane.sample_bits() != 8
        || frame.planes().len() != 1
    {
        return Err("expected a single 8-bit BGRA or BGRX plane");
    }
    Ok(PackedImage {
        width: plane.groups_per_row(),
        height: plane.row_count(),
        has_alpha: frame.pixel_format().info().has_alpha(),
        bytes: plane
            .data()
            .ok_or("non-contiguous rows, use plane.rows()")?,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pixels = [0u8; 40];
    let input = BorrowedVideoFrame::builder(&pixels, 4, 2, PixelFormat::Bgrx)
        .line_stride_bytes(20)
        .build()?;
    let packed = input.to_owned();
    let image = describe(&packed)?;
    println!(
        "{} × {}, {} active bytes, alpha = {}",
        image.width,
        image.height,
        image.bytes.len(),
        image.has_alpha
    );

    let planar = VideoFrame::builder()
        .resolution(4, 2)
        .pixel_format(PixelFormat::Nv12)
        .build()?;
    if let Err(reason) = describe(&planar) {
        println!("Cannot use NV12 here ({reason})");
    }
    Ok(())
}
