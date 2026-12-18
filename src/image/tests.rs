//! Tests of image encoding through the frame methods, checked against an
//! `f64` reference of the conversion formulas, round trips through synthetic
//! YUV, and decoders of every codec.

use super::{jpeg, png::row_buffer, webp, Plan, Source};
use crate::{
    image_encoding::{
        AlphaMode, ColorPolicy, Downscale, HdrPolicy, ImageFormat, ImageOptions, PngCompression,
        SampleDepth, YuvRange,
    },
    BorrowedVideoFrame, Error, PixelFormat, VideoFrame, YuvMatrix,
};

// ---------------------------------------------------------------------------
// Frames described by their code values
// ---------------------------------------------------------------------------

/// The sampling of a YUV format: log2 of its horizontal and vertical chroma
/// reduction, its bits a sample, and whether it has alpha.
#[derive(Debug, Clone, Copy)]
struct Sampling {
    h_shift: u32,
    v_shift: u32,
    bits: u32,
    alpha: bool,
}

const YUV_FORMATS: [PixelFormat; 11] = [
    PixelFormat::Uyvy,
    PixelFormat::Uyva,
    PixelFormat::P216,
    PixelFormat::Pa16,
    PixelFormat::Nv12,
    PixelFormat::I420,
    PixelFormat::Yv12,
    PixelFormat::Na48,
    PixelFormat::Nb48,
    PixelFormat::Na4g,
    PixelFormat::Nb4g,
];

const RGB_FORMATS: [PixelFormat; 4] = [
    PixelFormat::Rgba,
    PixelFormat::Bgra,
    PixelFormat::Rgbx,
    PixelFormat::Bgrx,
];

fn sampling(format: PixelFormat) -> Sampling {
    let (h_shift, v_shift, bits, alpha) = match format {
        PixelFormat::Uyvy => (1, 0, 8, false),
        PixelFormat::Uyva => (1, 0, 8, true),
        PixelFormat::P216 => (1, 0, 16, false),
        PixelFormat::Pa16 => (1, 0, 16, true),
        PixelFormat::Nv12 | PixelFormat::I420 | PixelFormat::Yv12 => (1, 1, 8, false),
        PixelFormat::Na48 => (0, 0, 8, false),
        PixelFormat::Nb48 => (0, 0, 8, true),
        PixelFormat::Na4g => (0, 0, 16, false),
        PixelFormat::Nb4g => (0, 0, 16, true),
        other => panic!("{other:?} is not YUV"),
    };
    Sampling {
        h_shift,
        v_shift,
        bits,
        alpha,
    }
}

/// A YUV frame as code values at the format's own depth.
#[derive(Debug, Clone)]
struct Codes {
    format: PixelFormat,
    width: usize,
    height: usize,
    luma: Vec<u16>,
    /// Cb and Cr at chroma resolution.
    chroma: Vec<(u16, u16)>,
    alpha: Vec<u16>,
}

impl Codes {
    fn new(
        format: PixelFormat,
        width: usize,
        height: usize,
        mut value: impl FnMut(Site) -> u16,
    ) -> Self {
        let s = sampling(format);
        let (cw, ch) = (width >> s.h_shift, height >> s.v_shift);
        let luma = (0..width * height).map(|i| value(Site::Luma(i))).collect();
        let chroma = (0..cw * ch)
            .map(|i| (value(Site::Cb(i)), value(Site::Cr(i))))
            .collect();
        let alpha = (0..width * height).map(|i| value(Site::Alpha(i))).collect();
        Self {
            format,
            width,
            height,
            luma,
            chroma,
            alpha,
        }
    }

    fn sampling(&self) -> Sampling {
        sampling(self.format)
    }

    /// The code values of pixel (x, y): Y, Cb, Cr and alpha, the alpha the
    /// maximum when the format has none.
    fn pixel(&self, x: usize, y: usize) -> [u16; 4] {
        let s = self.sampling();
        let (cb, cr) = self.chroma[(y >> s.v_shift) * (self.width >> s.h_shift) + (x >> s.h_shift)];
        let alpha = if s.alpha {
            self.alpha[y * self.width + x]
        } else {
            ((1u32 << s.bits) - 1) as u16
        };
        [self.luma[y * self.width + x], cb, cr, alpha]
    }

    /// The packed bytes of the frame in its format's plane layout.
    fn bytes(&self) -> Vec<u8> {
        let s = self.sampling();
        let (w, h) = (self.width, self.height);
        let cw = w >> s.h_shift;
        let mut out = Vec::new();
        let mut put = |value: u16| {
            if s.bits == 8 {
                out.push(u8::try_from(value).unwrap());
            } else {
                out.extend_from_slice(&value.to_ne_bytes());
            }
        };
        let chroma = |x: usize, y: usize| self.chroma[(y >> s.v_shift) * cw + (x >> s.h_shift)];
        match self.format {
            PixelFormat::Uyvy | PixelFormat::Uyva => {
                for y in 0..h {
                    for k in 0..w / 2 {
                        let (cb, cr) = chroma(2 * k, y);
                        put(cb);
                        put(self.luma[y * w + 2 * k]);
                        put(cr);
                        put(self.luma[y * w + 2 * k + 1]);
                    }
                }
            }
            PixelFormat::P216 | PixelFormat::Pa16 => {
                self.luma.iter().for_each(|&v| put(v));
                for y in 0..h {
                    for k in 0..w / 2 {
                        let (cb, cr) = chroma(2 * k, y);
                        put(cb);
                        put(cr);
                    }
                }
            }
            PixelFormat::Nv12 => {
                self.luma.iter().for_each(|&v| put(v));
                for &(cb, cr) in &self.chroma {
                    put(cb);
                    put(cr);
                }
            }
            PixelFormat::I420 | PixelFormat::Yv12 => {
                self.luma.iter().for_each(|&v| put(v));
                let cbs = self.chroma.iter().map(|&(cb, _)| cb);
                let crs = self.chroma.iter().map(|&(_, cr)| cr);
                if self.format == PixelFormat::I420 {
                    cbs.chain(crs).for_each(&mut put);
                } else {
                    crs.chain(cbs).for_each(&mut put);
                }
            }
            _ => {
                self.luma.iter().for_each(|&v| put(v));
                self.chroma.iter().for_each(|&(cb, _)| put(cb));
                self.chroma.iter().for_each(|&(_, cr)| put(cr));
            }
        }
        if s.alpha {
            self.alpha.iter().for_each(|&v| put(v));
        }
        out
    }

    fn frame(&self, metadata: Option<&str>) -> VideoFrame {
        let mut builder = VideoFrame::builder()
            .resolution(self.width as u32, self.height as u32)
            .pixel_format(self.format)
            .data(self.bytes());
        if let Some(metadata) = metadata {
            builder = builder.metadata(metadata);
        }
        builder.build().unwrap()
    }
}

/// Which code value a generator is asked for.
#[derive(Debug, Clone, Copy)]
enum Site {
    Luma(usize),
    Cb(usize),
    Cr(usize),
    Alpha(usize),
}

/// The spec's boundary codes at 8 bits.
const BOUNDARY: [u16; 16] = [
    0, 1, 15, 16, 17, 127, 128, 129, 234, 235, 236, 239, 240, 241, 254, 255,
];

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Boundary codes in every combination of Cb and Cr and cycling through luma,
/// with random low bits at 16 bits.
fn boundary_codes(format: PixelFormat, width: usize, height: usize) -> Codes {
    let bits = sampling(format).bits;
    let mut random = XorShift(0x5EED ^ format as u64);
    Codes::new(format, width, height, |site| {
        let boundary = match site {
            Site::Luma(i) | Site::Alpha(i) => BOUNDARY[(i * 7) % 16],
            Site::Cb(i) => BOUNDARY[i % 16],
            Site::Cr(i) => BOUNDARY[(i / 16) % 16],
        };
        if bits == 8 {
            boundary
        } else {
            (boundary << 8) | (random.next() as u16 & 0xFF)
        }
    })
}

/// Every code random.
fn random_codes(format: PixelFormat, width: usize, height: usize, seed: u64) -> Codes {
    let mask = if sampling(format).bits == 8 {
        0xFF
    } else {
        0xFFFF
    };
    let mut random = XorShift(seed);
    Codes::new(format, width, height, |_| random.next() as u16 & mask)
}

// ---------------------------------------------------------------------------
// The reference
// ---------------------------------------------------------------------------

/// The conversion formulas in `f64`, from code values at `bits` bits to RGB
/// at `max`.
fn reference_rgb(
    matrix: YuvMatrix,
    range: YuvRange,
    bits: u32,
    max: f64,
    [y, cb, cr]: [u16; 3],
) -> [f64; 3] {
    let code = |value: u16| f64::from(value) * f64::from(1u32 << (16 - bits));
    let (y, cb, cr) = (code(y), code(cb), code(cr));
    let (kr, kb) = match matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        _ => (0.2627, 0.0593),
    };
    let (luma, pb, pr) = match range {
        YuvRange::Limited => (
            (y - 4096.0) / 56064.0,
            (cb - 32768.0) / 57344.0,
            (cr - 32768.0) / 57344.0,
        ),
        _ => {
            let span = f64::from(((1u32 << bits) - 1) << (16 - bits));
            (y / span, (cb - 32768.0) / span, (cr - 32768.0) / span)
        }
    };
    let r = luma + 2.0 * (1.0 - kr) * pr;
    let b = luma + 2.0 * (1.0 - kb) * pb;
    let g = (luma - kr * r - kb * b) / (1.0 - kr - kb);
    [r, g, b].map(|value| (value.clamp(0.0, 1.0) * max).round())
}

/// The alpha of a source code at `bits` bits in an image at `max`.
fn reference_alpha(alpha: u16, bits: u32, max: f64) -> f64 {
    (f64::from(alpha) / f64::from((1u32 << bits) - 1) * max).round()
}

// ---------------------------------------------------------------------------
// Decoders
// ---------------------------------------------------------------------------

/// A decoded PNG: width, height, channels, bits a channel and samples.
#[derive(Debug, PartialEq, Eq)]
struct Decoded {
    width: u32,
    height: u32,
    channels: usize,
    bits: u32,
    samples: Vec<u16>,
}

fn decode_png(bytes: &[u8]) -> Decoded {
    let mut reader = ::png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buffer).unwrap();
    buffer.truncate(info.buffer_size());
    let channels = match info.color_type {
        ::png::ColorType::Rgba => 4,
        ::png::ColorType::Rgb => 3,
        other => panic!("unexpected PNG color type {other:?}"),
    };
    let (bits, samples) = match info.bit_depth {
        ::png::BitDepth::Eight => (8, buffer.iter().map(|&v| u16::from(v)).collect()),
        ::png::BitDepth::Sixteen => (
            16,
            buffer
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| u16::from_be_bytes(b))
                .collect(),
        ),
        other => panic!("unexpected PNG depth {other:?}"),
    };
    Decoded {
        width: info.width,
        height: info.height,
        channels,
        bits,
        samples,
    }
}

fn decode_webp(bytes: &[u8]) -> Decoded {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).unwrap();
    let (width, height) = decoder.dimensions();
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    let mut buffer = vec![0; decoder.output_buffer_size().unwrap()];
    decoder.read_image(&mut buffer).unwrap();
    Decoded {
        width,
        height,
        channels,
        bits: 8,
        samples: buffer.into_iter().map(u16::from).collect(),
    }
}

/// The chunk types of a PNG in order.
fn png_chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let mut chunks = Vec::new();
    let mut at = 8;
    while at < bytes.len() {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = bytes[at + 4..at + 8].try_into().unwrap();
        chunks.push((kind, bytes[at + 8..at + 8 + len].to_vec()));
        at += 12 + len;
    }
    chunks
}

fn options(format: ImageFormat) -> ImageOptions {
    ImageOptions::new(format)
}

fn invalid_frame(result: crate::Result<impl std::fmt::Debug>) -> crate::FrameDefect {
    match result {
        Err(Error::InvalidFrame(message)) => message,
        other => panic!("expected InvalidFrame, got {other:?}"),
    }
}

fn invalid_input(result: crate::Result<impl std::fmt::Debug>) -> crate::InputDefect {
    match result {
        Err(Error::InvalidInput(message)) => message,
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Conversion against the reference
// ---------------------------------------------------------------------------

/// Encode `codes` as a PNG at `depth` with `policy` and check every pixel
/// against the reference, at most one code apart.
fn check_against_reference(
    codes: &Codes,
    matrix: YuvMatrix,
    range: YuvRange,
    depth: SampleDepth,
    policy: ColorPolicy,
    metadata: Option<&str>,
) {
    let frame = codes.frame(metadata);
    let png = frame
        .encode_image(&options(ImageFormat::Png).depth(depth).color(policy))
        .unwrap();
    let decoded = decode_png(&png);
    let max = if depth == SampleDepth::Eight {
        255.0
    } else {
        65535.0
    };
    let channels = if codes.sampling().alpha { 4 } else { 3 };
    assert_eq!(
        (
            decoded.width as usize,
            decoded.height as usize,
            decoded.channels
        ),
        (codes.width, codes.height, channels)
    );
    let bits = codes.sampling().bits;
    for y in 0..codes.height {
        for x in 0..codes.width {
            let [luma, cb, cr, alpha] = codes.pixel(x, y);
            let rgb = reference_rgb(matrix, range, bits, max, [luma, cb, cr]);
            let at = (y * codes.width + x) * channels;
            for (c, want) in rgb
                .into_iter()
                .chain([reference_alpha(alpha, bits, max)])
                .take(channels)
                .enumerate()
            {
                let got = f64::from(decoded.samples[at + c]);
                assert!(
                    (got - want).abs() <= 1.0,
                    "{:?} {matrix:?} {range:?} {depth:?} pixel {x},{y} channel {c}: {got} against {want} from {:?}",
                    codes.format,
                    codes.pixel(x, y)
                );
            }
        }
    }
}

#[test]
fn every_reader_matrix_range_and_depth_matches_the_reference() {
    for format in YUV_FORMATS {
        for codes in [
            boundary_codes(format, 64, 32),
            random_codes(format, 18, 6, 0xC0DE ^ format as u64),
        ] {
            for matrix in [YuvMatrix::Bt601, YuvMatrix::Bt709, YuvMatrix::Bt2020] {
                for range in [YuvRange::Limited, YuvRange::Full] {
                    for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
                        check_against_reference(
                            &codes,
                            matrix,
                            range,
                            depth,
                            ColorPolicy::Override { matrix, range },
                            None,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_sdk_policy_takes_the_tagged_matrix_or_bt709_and_limited_range() {
    for format in [
        PixelFormat::Uyvy,
        PixelFormat::P216,
        PixelFormat::Nv12,
        PixelFormat::Nb4g,
    ] {
        let codes = random_codes(format, 16, 4, 0xFACE);
        for (metadata, matrix) in [
            (None, YuvMatrix::Bt709),
            (Some("<other/>"), YuvMatrix::Bt709),
            (
                Some("<ndi_color_info primaries=\"bt_601\"/>"),
                YuvMatrix::Bt709,
            ),
            (
                Some("<ndi_color_info matrix=\"bt_601\"/>"),
                YuvMatrix::Bt601,
            ),
            (
                Some("<ndi_color_info matrix=\"bt_709\"/>"),
                YuvMatrix::Bt709,
            ),
            (
                Some("<ndi_metadata_group><ndi_color_info matrix='bt_2020'/></ndi_metadata_group>"),
                YuvMatrix::Bt2020,
            ),
            (
                Some("<ndi_color_info matrix=\"bt_2100\" transfer=\"bt_709\"/>"),
                YuvMatrix::Bt2020,
            ),
        ] {
            for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
                check_against_reference(
                    &codes,
                    matrix,
                    YuvRange::Limited,
                    depth,
                    ColorPolicy::Sdk,
                    metadata,
                );
            }
        }
        // An override replaces the tag.
        check_against_reference(
            &codes,
            YuvMatrix::Bt601,
            YuvRange::Full,
            SampleDepth::Eight,
            ColorPolicy::Override {
                matrix: YuvMatrix::Bt601,
                range: YuvRange::Full,
            },
            Some("<ndi_color_info matrix=\"bt_2020\"/>"),
        );
    }
}

/// The forward matrix in `f64`: RGB at 8 bits to code values at the
/// source's `bits` bits, the inverse of the reference.
fn forward(matrix: YuvMatrix, range: YuvRange, bits: u32, [r, g, b]: [u8; 3]) -> [u16; 3] {
    let (kr, kb) = match matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        _ => (0.2627, 0.0593),
    };
    let [r, g, b] = [r, g, b].map(|v| f64::from(v) / 255.0);
    let luma = kr * r + (1.0 - kr - kb) * g + kb * b;
    let pb = (b - luma) / (2.0 * (1.0 - kb));
    let pr = (r - luma) / (2.0 * (1.0 - kr));
    let max = f64::from((1u32 << bits) - 1);
    let codes = match range {
        YuvRange::Limited => {
            let scale = f64::from(1u32 << (bits - 8));
            [16.0 + 219.0 * luma, 128.0 + 224.0 * pb, 128.0 + 224.0 * pr].map(|v| v * scale)
        }
        _ => {
            let half = f64::from(1u32 << (bits - 1));
            [max * luma, half + max * pb, half + max * pr]
        }
    };
    codes.map(|v| v.round().clamp(0.0, max) as u16)
}

#[test]
fn flat_colors_survive_a_round_trip_through_every_layout() {
    let colors: [[u8; 3]; 12] = [
        [0, 0, 0],
        [255, 255, 255],
        [128, 128, 128],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [0, 255, 255],
        [255, 0, 255],
        [255, 255, 0],
        [64, 128, 192],
        [200, 100, 50],
        [30, 60, 90],
    ];
    let (width, height) = (8 * colors.len(), 8);
    for format in YUV_FORMATS {
        let bits = sampling(format).bits;
        for matrix in [YuvMatrix::Bt601, YuvMatrix::Bt709, YuvMatrix::Bt2020] {
            for range in [YuvRange::Limited, YuvRange::Full] {
                let codes = Codes::new(format, width, height, |site| {
                    let s = sampling(format);
                    let block = |x: usize| colors[x / 8];
                    match site {
                        Site::Luma(i) => forward(matrix, range, bits, block(i % width))[0],
                        Site::Cb(i) => forward(
                            matrix,
                            range,
                            bits,
                            block((i % (width >> s.h_shift)) << s.h_shift),
                        )[1],
                        Site::Cr(i) => forward(
                            matrix,
                            range,
                            bits,
                            block((i % (width >> s.h_shift)) << s.h_shift),
                        )[2],
                        Site::Alpha(_) => ((1u32 << bits) - 1) as u16,
                    }
                });
                let png = codes
                    .frame(None)
                    .encode_image(
                        &options(ImageFormat::Png)
                            .alpha(AlphaMode::Discard)
                            .color(ColorPolicy::Override { matrix, range }),
                    )
                    .unwrap();
                let decoded = decode_png(&png);
                assert_eq!(decoded.channels, 3);
                let tolerance = if bits == 8 { 2 } else { 1 };
                for (i, pixel) in decoded.samples.as_chunks::<3>().0.iter().enumerate() {
                    let want = colors[(i % width) / 8];
                    for (got, want) in pixel.iter().zip(want) {
                        assert!(
                            got.abs_diff(u16::from(want)) <= tolerance,
                            "{format:?} {matrix:?} {range:?} pixel {i}: {pixel:?} against {want:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_chroma_impulse_covers_exactly_the_pixels_it_is_sited_on() {
    let neutral = |bits: u32| 128u16 << (bits - 8);
    for format in YUV_FORMATS {
        let s = sampling(format);
        let (width, height) = (16, 8);
        let (cw, ch) = (width >> s.h_shift, height >> s.v_shift);
        let impulse = (ch / 2) * cw + cw / 2;
        let codes = Codes::new(format, width, height, |site| match site {
            Site::Luma(_) => 126 << (s.bits - 8),
            Site::Alpha(_) => ((1u32 << s.bits) - 1) as u16,
            Site::Cb(i) | Site::Cr(i) if i == impulse => 200 << (s.bits - 8),
            Site::Cb(_) | Site::Cr(_) => neutral(s.bits),
        });
        let decoded = decode_png(
            &codes
                .frame(None)
                .encode_image(&crate::image_encoding::ImageOptions::new(
                    crate::image_encoding::ImageFormat::Png,
                ))
                .unwrap(),
        );
        let channels = decoded.channels;
        let gray = &decoded.samples[..channels];
        let changed: Vec<(usize, usize)> = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|&(x, y)| &decoded.samples[(y * width + x) * channels..][..channels] != gray)
            .collect();
        let (cx, cy) = (impulse % cw, impulse / cw);
        let expected: Vec<(usize, usize)> = (cy << s.v_shift..(cy + 1) << s.v_shift)
            .flat_map(|y| (cx << s.h_shift..(cx + 1) << s.h_shift).map(move |x| (x, y)))
            .collect();
        assert_eq!(changed, expected, "{format:?}");
    }
}

#[test]
fn jpeg_averaging_preserves_color_on_odd_and_even_rows_and_columns() {
    use PixelFormat::{Na48, Nv12, Rgba, Uyvy};

    // A one-pixel red line in a 16×16 output. RGBA and NA48 have full
    // chroma. UYVY shares chroma across a pair of columns, NV12 across a
    // 2×2 block. At half size both can supply a line in either direction.
    for (format, downscale) in [
        (Rgba, Downscale::Off),
        (Na48, Downscale::Off),
        (Uyvy, Downscale::Off),
        (Rgba, Downscale::Half),
        (Uyvy, Downscale::Half),
        (Nv12, Downscale::Half),
    ] {
        let size = 16 << downscale.shift();
        for vertical in [false, true] {
            if vertical && format == Uyvy && downscale == Downscale::Off {
                continue;
            }
            let frames = [8, 9].map(|line| {
                let mut rgba = [128, 128, 128, 255].repeat(size * size);
                for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let coordinate = if vertical { i % size } else { i / size };
                    if coordinate >> downscale.shift() == line {
                        *pixel = [255, 0, 0, 255];
                    }
                }
                frame_from_rgba(format, size, size, &rgba)
            });
            for quality in [50, 85, 89] {
                let options = options(ImageFormat::Jpeg(quality))
                    .downscale(downscale)
                    .jpeg_average_chroma(true);
                let [even, odd] = frames.each_ref().map(|frame| {
                    let (jpeg, reads) =
                        super::read::count_rows(|| frame.encode_image(&options).unwrap());
                    assert_eq!(reads == 0, format == Rgba && downscale == Downscale::Off);
                    let rgb = jpeg_decoder::Decoder::new(jpeg.as_slice())
                        .decode()
                        .unwrap();
                    // R − G isolates the red line's chroma from its luma.
                    [7, 8, 9, 10].map(|at| {
                        let i = if vertical { 8 * 16 + at } else { at * 16 + 8 };
                        rgb[3 * i].saturating_sub(rgb[3 * i + 1])
                    })
                });
                // Compare the lines themselves and the profile across the
                // pair. Averaging halves the contrast of 255. Interpolation
                // leaves roughly 96 in the pair and 32 on each neighbor
                // before allowing for JPEG quantization.
                assert!(
                    even[1].abs_diff(odd[2]) <= 4
                        && even.into_iter().zip(odd).all(|(a, b)| a.abs_diff(b) <= 4)
                        && even[1].min(even[2]) > 70
                        && even[0].max(even[3]) < 50,
                    "{format:?} {downscale:?} vertical={vertical} q={quality}: {even:?} vs {odd:?}"
                );
            }
        }
    }
}

#[test]
fn jpeg_chroma_averaging_only_changes_subsampled_jpeg() {
    let frame = frame_from_rgba(PixelFormat::Rgba, 32, 32, &rgb_bytes(32, 32, 42));
    let jpeg = options(ImageFormat::Jpeg(89));
    let default_image = frame.encode_image(&jpeg).unwrap();
    let averaged = jpeg.jpeg_average_chroma(true);
    assert_ne!(frame.encode_image(&averaged).unwrap(), default_image);
    assert_eq!(
        frame
            .encode_image(&averaged.jpeg_average_chroma(false))
            .unwrap(),
        default_image
    );

    for format in [
        ImageFormat::Jpeg(90),
        ImageFormat::Jpeg(100),
        ImageFormat::Png,
        ImageFormat::WebpLossless,
        ImageFormat::WebpLossy(75),
    ] {
        let defaults = options(format);
        assert_eq!(
            frame.encode_image(&defaults).unwrap(),
            frame
                .encode_image(&defaults.jpeg_average_chroma(true))
                .unwrap(),
            "{format:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Layouts and frame types
// ---------------------------------------------------------------------------

/// Every way an image can be asked for, for comparisons between layouts.
fn every_output() -> Vec<ImageOptions> {
    vec![
        options(ImageFormat::Png),
        options(ImageFormat::Png).depth(SampleDepth::Sixteen),
        options(ImageFormat::Png).alpha(AlphaMode::Discard),
        options(ImageFormat::Png).downscale(Downscale::Half),
        options(ImageFormat::Jpeg(85)),
        options(ImageFormat::Jpeg(85)).jpeg_average_chroma(true),
        options(ImageFormat::Jpeg(90)).downscale(Downscale::Quarter),
        options(ImageFormat::WebpLossless),
        options(ImageFormat::WebpLossless).alpha(AlphaMode::Discard),
        options(ImageFormat::WebpLossy(75)),
        options(ImageFormat::WebpLossy(90))
            .alpha(AlphaMode::Discard)
            .downscale(Downscale::Quarter),
    ]
}

fn rgb_bytes(width: usize, height: usize, seed: u64) -> Vec<u8> {
    let mut random = XorShift(seed);
    (0..width * height * 4)
        .map(|_| random.next() as u8)
        .collect()
}

/// The packed bytes of a frame of `format`.
fn any_frame_bytes(format: PixelFormat, width: usize, height: usize, seed: u64) -> Vec<u8> {
    if RGB_FORMATS.contains(&format) {
        rgb_bytes(width, height, seed)
    } else {
        random_codes(format, width, height, seed).bytes()
    }
}

struct ImagePixels {
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: usize,
    bytes: Vec<u8>,
}

impl ImagePixels {
    fn builder(&self) -> crate::BorrowedVideoFrameBuilder<'_> {
        BorrowedVideoFrame::builder(&self.bytes, self.width, self.height, self.format)
            .line_stride_bytes(self.stride)
    }

    fn frame(&self) -> BorrowedVideoFrame<'_> {
        self.builder().build().unwrap()
    }
}

// SAFETY: the synthetic guard points into the borrowed frame and releases
// nothing when dropped. The borrow keeps the descriptor's pixels and metadata alive.
fn as_test_capture(frame: &impl crate::frames::VideoParts) -> crate::FrameSyncVideoRef<'_> {
    use crate::capture::{FrameSyncVideoFree, Guard};
    use crate::frames::VideoPartsExt;
    unsafe {
        crate::FrameSyncVideoRef::new(Guard::<FrameSyncVideoFree>::with_test_free(
            std::ptr::null_mut(),
            frame.video_descriptor(),
            |_, _| {},
        ))
    }
    .unwrap()
}

/// `packed` laid out with `padding` bytes after each row of the first
/// plane, and the matching padding in the others, as the SDK pads. The
/// padding bytes are 0xEE.
fn padded(
    format: PixelFormat,
    width: u32,
    height: u32,
    packed: &[u8],
    padding: usize,
) -> ImagePixels {
    let packed = VideoFrame::builder()
        .resolution(width, height)
        .pixel_format(format)
        .data(packed.to_vec())
        .build()
        .unwrap();
    let stride = packed.line_stride_bytes() + padding;
    let len = format.buffer_len(width, height, Some(stride)).unwrap();
    let mut frame = ImagePixels {
        format,
        width,
        height,
        stride,
        bytes: vec![0xEE; len],
    };
    let base = frame.bytes.as_ptr() as usize;
    let starts: Vec<usize> = frame
        .frame()
        .planes()
        .flat_map(|plane| plane.rows())
        .map(|row| row.as_ptr() as usize - base)
        .collect();
    for (start, row) in starts
        .into_iter()
        .zip(packed.planes().flat_map(|plane| plane.rows()))
    {
        frame.bytes[start..start + row.len()].copy_from_slice(row);
    }
    frame
}

#[test]
fn padded_rows_odd_heights_and_the_smallest_frames_encode_like_packed_ones() {
    for format in PixelFormat::ALL {
        let four_twenty = matches!(
            format,
            PixelFormat::Nv12 | PixelFormat::I420 | PixelFormat::Yv12
        );
        let sizes: &[(u32, u32)] = if four_twenty {
            &[(2, 2), (18, 6), (34, 18)]
        } else {
            &[(2, 1), (4, 3), (18, 5), (34, 17)]
        };
        for &(width, height) in sizes {
            let packed = any_frame_bytes(format, width as usize, height as usize, 99);
            let frame = VideoFrame::builder()
                .resolution(width, height)
                .pixel_format(format)
                .data(packed.clone())
                .build()
                .unwrap();
            for padding in [4, 64] {
                let pixels = padded(format, width, height, &packed, padding);
                let padded = pixels.frame();
                assert!(padded.line_stride_bytes() > frame.line_stride_bytes());
                for options in every_output() {
                    assert_eq!(
                        padded.encode_image(&options).unwrap(),
                        frame.encode_image(&options).unwrap(),
                        "{format:?} {width}x{height} padding {padding} {options:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_frame_type_encodes_the_same_bytes() {
    for format in PixelFormat::ALL {
        let (width, height) = (18u32, 6u32);
        let packed = any_frame_bytes(format, width as usize, height as usize, 5);
        let owned = VideoFrame::builder()
            .resolution(width, height)
            .pixel_format(format)
            .data(packed.clone())
            .metadata("<ndi_color_info matrix=\"bt_601\"/>")
            .build()
            .unwrap();
        let padded = padded(format, width, height, &packed, 8);
        let captured = as_test_capture(&owned);
        let borrowed = BorrowedVideoFrame::builder(&packed, width, height, format)
            .metadata(c"<ndi_color_info matrix=\"bt_601\"/>")
            .build()
            .unwrap();
        for options in every_output() {
            let expected = owned.encode_image(&options).unwrap();
            assert_eq!(
                captured.encode_image(&options).unwrap(),
                expected,
                "{format:?} {options:?}"
            );
            assert_eq!(
                borrowed.encode_image(&options).unwrap(),
                expected,
                "{format:?} {options:?}"
            );
            let mut reused = vec![1, 2, 3];
            reused.clear();
            borrowed.encode_image_to(&options, &mut reused).unwrap();
            assert_eq!(reused, expected);
            // The padded copy has no metadata, so only RGB frames, which
            // the matrix does not touch, agree with it.
            if RGB_FORMATS.contains(&format) {
                assert_eq!(
                    as_test_capture(&padded.frame())
                        .encode_image(&options)
                        .unwrap(),
                    expected
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PNG and scalar JPEG output identity
// ---------------------------------------------------------------------------

/// SHA-256 of the encoded output for the RGB formats. PNG with alpha and
/// scalar JPEG keep 2.0's bytes. Opaque PNG records the three-channel output.
/// Each hash covers sizes 2×1, 2×2, 18×19, 64×33 and 130×67, packed and
/// padded rows, noise and gradient content.
const IDENTITY_HASHES: [(PixelFormat, Option<u8>, &str); 28] = [
    (
        PixelFormat::Rgba,
        None,
        "8b6a1a6fa0442ac9a2e7e1fdfc8608d1447d42cd48497325238f7f04fb60ef2b",
    ),
    (
        PixelFormat::Rgba,
        Some(1),
        "6a95d2393cc79d5ee1d8379533b6104d2ca3c375ab3fafdd8680751dfe7084af",
    ),
    (
        PixelFormat::Rgba,
        Some(50),
        "dbd3d139edea67c7e5815eb2cb9f8695690384a060300f916b445ebbdf65a9ff",
    ),
    (
        PixelFormat::Rgba,
        Some(85),
        "26ad91537bd9d6ef1bdf89c75dab1006ddf168956b41501aba4a606bcc4cafe7",
    ),
    (
        PixelFormat::Rgba,
        Some(89),
        "c49592df5120fe1feb20217a6104f3cd5978c2ef85972acbc9fe27ee2e22c095",
    ),
    (
        PixelFormat::Rgba,
        Some(90),
        "0e9ef62103266806fcb4a5bd7b4bfd0fdd6891a475898200897a2e6b489ee20b",
    ),
    (
        PixelFormat::Rgba,
        Some(100),
        "7fe741321490a6edc60d2bb621e95b46f7f9ba16fc26dec78e9842de0249e4b0",
    ),
    (
        PixelFormat::Bgra,
        None,
        "03c0670be8d0ff1f0bc147acfc6ba1867ca34c338ceb52fb99872b941b69d2aa",
    ),
    (
        PixelFormat::Bgra,
        Some(1),
        "9c10d54f1c27feccc21cfc2cfea76132022e421f090b55ad03e89a735ea184e9",
    ),
    (
        PixelFormat::Bgra,
        Some(50),
        "429ddce45abdd489698b12bf82a6912f9fce39499b7be9062fff66e9e4d99c27",
    ),
    (
        PixelFormat::Bgra,
        Some(85),
        "ec80964faa9e0840f07cbe0638c9e66cb6555325584f004fee87a7bf6f523fee",
    ),
    (
        PixelFormat::Bgra,
        Some(89),
        "492f9505d0de7467ab9b98d3760058d72af85df4c62b719daf6c97a346cc7c9b",
    ),
    (
        PixelFormat::Bgra,
        Some(90),
        "a879797d164545e7e65edabe2c924dd7911b66087361f32373172ccb3b782c6a",
    ),
    (
        PixelFormat::Bgra,
        Some(100),
        "8727a6a2ef622d4f0758b96cf9a10b49567ce82e6abefc29c5bcf8fffd5c89f0",
    ),
    (
        PixelFormat::Rgbx,
        None,
        "4007f5d8854053e2721a50d9603988c64a5d695ae05975676f3235c8b63cf90b",
    ),
    (
        PixelFormat::Rgbx,
        Some(1),
        "6a95d2393cc79d5ee1d8379533b6104d2ca3c375ab3fafdd8680751dfe7084af",
    ),
    (
        PixelFormat::Rgbx,
        Some(50),
        "dbd3d139edea67c7e5815eb2cb9f8695690384a060300f916b445ebbdf65a9ff",
    ),
    (
        PixelFormat::Rgbx,
        Some(85),
        "26ad91537bd9d6ef1bdf89c75dab1006ddf168956b41501aba4a606bcc4cafe7",
    ),
    (
        PixelFormat::Rgbx,
        Some(89),
        "c49592df5120fe1feb20217a6104f3cd5978c2ef85972acbc9fe27ee2e22c095",
    ),
    (
        PixelFormat::Rgbx,
        Some(90),
        "0e9ef62103266806fcb4a5bd7b4bfd0fdd6891a475898200897a2e6b489ee20b",
    ),
    (
        PixelFormat::Rgbx,
        Some(100),
        "7fe741321490a6edc60d2bb621e95b46f7f9ba16fc26dec78e9842de0249e4b0",
    ),
    (
        PixelFormat::Bgrx,
        None,
        "a8bc14eb1d951622f2b3d9693682b95fecdc8572247d4eb8a595168a626e3493",
    ),
    (
        PixelFormat::Bgrx,
        Some(1),
        "9c10d54f1c27feccc21cfc2cfea76132022e421f090b55ad03e89a735ea184e9",
    ),
    (
        PixelFormat::Bgrx,
        Some(50),
        "429ddce45abdd489698b12bf82a6912f9fce39499b7be9062fff66e9e4d99c27",
    ),
    (
        PixelFormat::Bgrx,
        Some(85),
        "ec80964faa9e0840f07cbe0638c9e66cb6555325584f004fee87a7bf6f523fee",
    ),
    (
        PixelFormat::Bgrx,
        Some(89),
        "492f9505d0de7467ab9b98d3760058d72af85df4c62b719daf6c97a346cc7c9b",
    ),
    (
        PixelFormat::Bgrx,
        Some(90),
        "a879797d164545e7e65edabe2c924dd7911b66087361f32373172ccb3b782c6a",
    ),
    (
        PixelFormat::Bgrx,
        Some(100),
        "8727a6a2ef622d4f0758b96cf9a10b49567ce82e6abefc29c5bcf8fffd5c89f0",
    ),
];

/// The inputs the hashes were recorded from, in recording order.
fn identity_frames(format: PixelFormat) -> Vec<ImagePixels> {
    let mut frames = Vec::new();
    for (width, height) in [(2u32, 1u32), (2, 2), (18, 19), (64, 33), (130, 67)] {
        for padding in [0usize, 12] {
            for noise in [true, false] {
                let (w, h) = (width as usize, height as usize);
                let stride = w * 4 + padding;
                let mut data = vec![0xCD; stride * h];
                let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ (w * 1000 + h) as u64;
                for y in 0..h {
                    for x in 0..w {
                        let pixel = &mut data[y * stride + x * 4..][..4];
                        if noise {
                            for byte in pixel {
                                seed ^= seed << 13;
                                seed ^= seed >> 7;
                                seed ^= seed << 17;
                                *byte = seed as u8;
                            }
                        } else {
                            pixel.copy_from_slice(&[
                                (x * 255 / (w - 1)) as u8,
                                (y * 255 / (h - 1).max(1)) as u8,
                                ((x + y) * 7) as u8,
                                (x * 3 + y * 5) as u8,
                            ]);
                        }
                    }
                }
                frames.push(ImagePixels {
                    format,
                    width,
                    height,
                    stride,
                    bytes: data,
                });
            }
        }
    }
    frames
}

fn identity_hash(images: impl Iterator<Item = Vec<u8>>) -> String {
    let mut all = Vec::new();
    for image in images {
        all.extend_from_slice(&(image.len() as u64).to_le_bytes());
        all.extend_from_slice(&image);
    }
    sha256(&all)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn png_and_scalar_jpeg_pin_encoded_bytes() {
    // JPEG's runtime SIMD dispatch can change encoded bytes. Its contract is
    // covered by independent decoded-quality checks rather than scalar hashes.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    let accelerated = std::is_x86_feature_detected!("avx2");
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    let accelerated = false;
    for (format, quality, expected) in IDENTITY_HASHES
        .into_iter()
        .filter(|(_, quality, _)| quality.is_none() || !accelerated)
    {
        let frames = identity_frames(format);
        let shortcut = identity_hash(frames.iter().map(ImagePixels::frame).map(|frame| {
            match quality {
                None => frame
                    .encode_image(&crate::image_encoding::ImageOptions::new(
                        crate::image_encoding::ImageFormat::Png,
                    ))
                    .unwrap(),
                Some(quality) => frame
                    .encode_image(&crate::image_encoding::ImageOptions::new(
                        crate::image_encoding::ImageFormat::Jpeg(quality),
                    ))
                    .unwrap(),
            }
        }));
        assert_eq!(shortcut, expected, "{format:?} {quality:?} shortcut");
        let options = ImageOptions::new(quality.map_or(ImageFormat::Png, ImageFormat::Jpeg));
        let mut buffer = Vec::new();
        let streamed = identity_hash(frames.iter().map(|frame| {
            buffer.clear();
            as_test_capture(&frame.frame())
                .encode_image_to(&options, &mut buffer)
                .unwrap();
            buffer.clone()
        }));
        assert_eq!(
            streamed, expected,
            "{format:?} {quality:?} streamed from a capture"
        );
        // An SDR tag changes nothing.
        let tagged = identity_hash(frames.iter().map(|frame| {
            let tagged = frame
                .builder()
                .metadata(
                    c"<ndi_color_info transfer=\"bt_709\" matrix=\"bt_709\" primaries=\"bt_709\"/>",
                )
                .build()
                .unwrap();
            tagged.encode_image(&options).unwrap()
        }));
        assert_eq!(tagged, expected, "{format:?} {quality:?} SDR-tagged");
    }
}

#[test]
fn sha256_matches_known_vectors() {
    let hex = |digest: [u8; 32]| {
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    assert_eq!(
        hex(sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(sha256(&[b'a'; 1000])),
        "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
    );
}

/// SHA-256 (FIPS 180-4), for the identity hashes, which `sha256sum` can
/// check.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (k, w) in K.iter().zip(w) {
            let t1 = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(*k)
                .wrapping_add(w);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (word, add) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *word = word.wrapping_add(add);
        }
    }
    let mut digest = [0; 32];
    for (bytes, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = word.to_be_bytes();
    }
    digest
}

// ---------------------------------------------------------------------------
// Codecs: exact decodes, PNG levels, data URLs
// ---------------------------------------------------------------------------

#[test]
fn every_png_level_and_lossless_webp_decode_to_the_converted_pixels() {
    for format in PixelFormat::ALL {
        let (width, height) = (34u32, 10u32);
        let packed = any_frame_bytes(format, width as usize, height as usize, 21);
        let padded = padded(format, width, height, &packed, 8);
        let packed = BorrowedVideoFrame::builder(&packed, width, height, format)
            .build()
            .unwrap();
        for frame in [packed, padded.frame()] {
            for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
                let reference = decode_png(
                    &frame
                        .encode_image(&options(ImageFormat::Png).alpha(alpha))
                        .unwrap(),
                );
                assert_eq!(
                    reference.channels,
                    if alpha.keeps_alpha() && format.info().has_alpha() {
                        4
                    } else {
                        3
                    }
                );
                for level in [
                    PngCompression::Fast,
                    PngCompression::Balanced,
                    PngCompression::High,
                ] {
                    let png = frame
                        .encode_image(
                            &options(ImageFormat::Png)
                                .alpha(alpha)
                                .png_compression(level),
                        )
                        .unwrap();
                    assert_eq!(
                        decode_png(&png),
                        reference,
                        "{format:?} {alpha:?} {level:?}"
                    );
                }
                let webp = frame
                    .encode_image(&options(ImageFormat::WebpLossless).alpha(alpha))
                    .unwrap();
                let decoded = decode_webp(&webp);
                // WebP decoders report alpha only when it is used.
                let expected: Vec<u16> = if decoded.channels == reference.channels {
                    reference.samples.clone()
                } else {
                    reference
                        .samples
                        .chunks_exact(reference.channels)
                        .flat_map(|pixel| pixel[..3].to_vec())
                        .collect()
                };
                assert_eq!((decoded.width, decoded.height), (width, height));
                assert_eq!(decoded.samples, expected, "{format:?} {alpha:?} WebP");
            }
        }
    }
    // An RGBA frame's own bytes, read in place, decode back to themselves.
    let rgba = rgb_bytes(34, 10, 3);
    let frame = VideoFrame::builder()
        .resolution(34, 10)
        .pixel_format(PixelFormat::Rgba)
        .data(rgba.clone())
        .build()
        .unwrap();
    let decoded = decode_webp(
        &frame
            .encode_image(&options(ImageFormat::WebpLossless))
            .unwrap(),
    );
    assert_eq!(
        decoded.samples,
        rgba.iter().map(|&v| u16::from(v)).collect::<Vec<_>>()
    );
}

#[test]
fn lossy_webp_reduces_every_pixel_format_and_preserves_alpha() {
    for format in PixelFormat::ALL {
        let frame = VideoFrame::builder()
            .resolution(18, 10)
            .pixel_format(format)
            .data(any_frame_bytes(format, 18, 10, 21))
            .build()
            .unwrap();
        for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
            for downscale in [
                Downscale::Off,
                Downscale::Half,
                Downscale::Quarter,
                Downscale::Eighth,
            ] {
                let reference = decode_png(
                    &frame
                        .encode_image(&options(ImageFormat::Png).alpha(alpha).downscale(downscale))
                        .unwrap(),
                );
                let rgba: Vec<u8> = reference
                    .samples
                    .chunks_exact(reference.channels)
                    .flat_map(|p| {
                        [
                            p[0] as u8,
                            p[1] as u8,
                            p[2] as u8,
                            p.get(3).map_or(255, |alpha| *alpha as u8),
                        ]
                    })
                    .collect();
                let image = frame
                    .encode_image(
                        &options(ImageFormat::WebpLossy(75))
                            .alpha(alpha)
                            .downscale(downscale),
                    )
                    .unwrap();
                let decoded = decode_webp(&image);
                assert_eq!(
                    (decoded.width, decoded.height),
                    (reference.width, reference.height)
                );
                let transparent = rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255);
                assert_eq!(decoded.channels, if transparent { 4 } else { 3 });
                if transparent {
                    let actual: Vec<u16> = decoded
                        .samples
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|p| p[3])
                        .collect();
                    let expected: Vec<u16> = rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|p| u16::from(p[3]))
                        .collect();
                    assert_eq!(actual, expected, "{format:?} {downscale:?} alpha");
                }
            }
        }
    }
}

#[test]
fn keep_writes_rgb_for_opaque_sources_and_preserves_source_alpha() {
    for format in PixelFormat::ALL {
        let frame = VideoFrame::builder()
            .resolution(18, 10)
            .pixel_format(format)
            .data(any_frame_bytes(format, 18, 10, 21))
            .build()
            .unwrap();
        let source = Source::new(&frame);
        let has_alpha = format.info().has_alpha();
        let source_channels = if has_alpha { 4 } else { 3 };
        for downscale in [Downscale::Off, Downscale::Half] {
            for (codec, depth, channels) in [
                (ImageFormat::Png, SampleDepth::Eight, source_channels),
                (ImageFormat::Png, SampleDepth::Sixteen, source_channels),
                (
                    ImageFormat::WebpLossless,
                    SampleDepth::Eight,
                    source_channels,
                ),
                (ImageFormat::WebpLossy(75), SampleDepth::Eight, 4),
            ] {
                let keep = options(codec).depth(depth).downscale(downscale);
                let plan = Plan::new(&source, &keep).unwrap();
                assert_eq!(plan.alpha, has_alpha, "{format:?} {keep:?}");
                assert_eq!(plan.channels().count(), channels, "{format:?} {keep:?}");
                let image = frame.encode_image(&keep).unwrap();
                if codec == ImageFormat::Png {
                    assert_eq!(decode_png(&image).channels, channels, "{format:?} {keep:?}");
                } else if !has_alpha {
                    assert_eq!(decode_webp(&image).channels, 3, "{format:?} {keep:?}");
                }
                if !has_alpha {
                    let discarded = frame.encode_image(&keep.alpha(AlphaMode::Discard)).unwrap();
                    assert_eq!(image, discarded, "{format:?} {codec:?} {downscale:?}");
                }
            }
        }
    }
}

#[test]
fn lossy_webp_effort_and_color_conversion_preserve_alpha() {
    let (width, height) = (64, 48);
    let mut rgba = content_rgba("photographic", width, height, None);
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel[3] = (i % 256) as u8;
    }
    let expected_alpha: Vec<_> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| u16::from(pixel[3]))
        .collect();
    let frame = frame_from_rgba(PixelFormat::Rgba, width, height, &rgba);
    let defaults = options(ImageFormat::WebpLossy(75));
    let default_image = frame.encode_image(&defaults).unwrap();
    assert_eq!(
        default_image,
        frame
            .encode_image(&defaults.clone().webp_effort(4).webp_sharp_yuv(true))
            .unwrap()
    );
    assert_ne!(
        default_image,
        frame
            .encode_image(&defaults.clone().webp_effort(0))
            .unwrap()
    );
    assert_ne!(
        default_image,
        frame
            .encode_image(&defaults.clone().webp_sharp_yuv(false))
            .unwrap()
    );
    for effort in 0..=6 {
        for sharp_yuv in [false, true] {
            let options = defaults
                .clone()
                .webp_effort(effort)
                .webp_sharp_yuv(sharp_yuv);
            let image = frame.encode_image(&options).unwrap();
            let mut streamed = Vec::new();
            frame.encode_image_to(&options, &mut streamed).unwrap();
            assert_eq!(image, streamed);
            let decoded = decode_webp(&image);
            assert_eq!(
                (decoded.width, decoded.height, decoded.channels),
                (width as u32, height as u32, 4)
            );
            let alpha: Vec<_> = decoded
                .samples
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .collect();
            assert_eq!(
                alpha, expected_alpha,
                "effort {effort}, SharpYUV {sharp_yuv}"
            );
        }
    }
}

#[test]
fn lossy_webp_quality_controls_size_and_color_fidelity() {
    let (width, height) = (128, 96);
    let rgba = content_rgba("photographic", width, height, None);
    let frame = frame_from_rgba(PixelFormat::Rgba, width, height, &rgba);
    let rgb: Vec<u16> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| p[..3].iter().copied().map(u16::from))
        .collect();
    let mut measurements = Vec::new();
    for quality in [0, 1, 50, 75, 100] {
        let options = options(ImageFormat::WebpLossy(quality));
        let image = frame.encode_image(&options).unwrap();
        assert!(image_webp::WebPDecoder::new(std::io::Cursor::new(&image))
            .unwrap()
            .is_lossy());
        let mut streamed = Vec::new();
        frame.encode_image_to(&options, &mut streamed).unwrap();
        assert_eq!(image, streamed);
        let decoded = decode_webp(&image);
        assert_eq!(
            (decoded.width, decoded.height, decoded.channels),
            (width as u32, height as u32, 3)
        );
        let error: u64 = decoded
            .samples
            .iter()
            .zip(&rgb)
            .map(|(&a, &b)| {
                let difference = i64::from(a) - i64::from(b);
                (difference * difference) as u64
            })
            .sum();
        measurements.push((image.len(), error));
    }
    let (small, inaccurate) = measurements[0];
    let (large, accurate) = measurements[4];
    assert!(small < large && accurate < inaccurate, "{measurements:?}");
    assert!(accurate > 0, "quality 100 is still lossy");
    assert!(
        small
            < frame
                .encode_image(&options(ImageFormat::WebpLossless))
                .unwrap()
                .len()
    );
}

#[test]
fn data_urls_carry_the_image_and_are_allocated_once() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let frame = random_codes(PixelFormat::Uyvy, 18, 6, 1).frame(None);
    for (format, prefix) in [
        (ImageFormat::Png, "data:image/png;base64,"),
        (ImageFormat::Jpeg(70), "data:image/jpeg;base64,"),
        (ImageFormat::WebpLossless, "data:image/webp;base64,"),
        (ImageFormat::WebpLossy(75), "data:image/webp;base64,"),
    ] {
        let url = frame.encode_image_data_url(&options(format)).unwrap();
        assert_eq!(url.capacity(), url.len());
        let image = STANDARD.decode(url.strip_prefix(prefix).unwrap()).unwrap();
        assert_eq!(image, frame.encode_image(&options(format)).unwrap());
        assert_eq!(
            frame
                .encode_image_data_url(&crate::image_encoding::ImageOptions::new(format))
                .unwrap(),
            url
        );
    }
}

#[test]
fn sixteen_bit_png_keeps_high_bit_depth_precision() {
    // Codes that differ only in their low byte stay distinct at 16 bits.
    let codes = Codes::new(PixelFormat::P216, 4, 1, |site| match site {
        Site::Luma(i) => 0x8000 + i as u16,
        _ => 0x8000,
    });
    let frame = codes.frame(None);
    let decoded = decode_png(
        &frame
            .encode_image(&options(ImageFormat::Png).depth(SampleDepth::Sixteen))
            .unwrap(),
    );
    assert_eq!(decoded.bits, 16);
    assert_eq!(decoded.channels, 3);
    let greens: Vec<u16> = decoded
        .samples
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| p[1])
        .collect();
    assert!(
        greens.windows(2).all(|pair| pair[0] < pair[1]),
        "{greens:?}"
    );
    // An 8-bit source scales exactly.
    let rgba = VideoFrame::builder()
        .resolution(2, 1)
        .pixel_format(PixelFormat::Rgba)
        .data(vec![0, 1, 254, 255, 128, 129, 2, 3])
        .build()
        .unwrap();
    let decoded = decode_png(
        &rgba
            .encode_image(&options(ImageFormat::Png).depth(SampleDepth::Sixteen))
            .unwrap(),
    );
    assert_eq!(
        decoded.samples,
        [
            0,
            257,
            254 * 257,
            65535,
            128 * 257,
            129 * 257,
            2 * 257,
            3 * 257
        ]
    );
}

// ---------------------------------------------------------------------------
// HDR and cICP
// ---------------------------------------------------------------------------

#[test]
fn every_transfer_agrees_on_hdr_refusal_and_png_color_code() {
    for transfer in crate::TransferFunction::ALL {
        let sdk_name = match transfer {
            crate::TransferFunction::Bt601 => "bt_601",
            crate::TransferFunction::Bt709 => "bt_709",
            crate::TransferFunction::Bt2020 => "bt_2020",
            crate::TransferFunction::Hlg => "bt_2100_hlg",
            crate::TransferFunction::Pq => "bt_2100_pq",
        };
        let metadata = format!("<ndi_color_info transfer=\"{sdk_name}\" primaries=\"bt_2020\"/>");
        let frame = VideoFrame::builder()
            .resolution(2, 2)
            .metadata(metadata.as_str())
            .build()
            .unwrap();
        let color = frame.color_info().unwrap().unwrap();
        assert_eq!(color.is_hdr(), transfer.is_hdr());
        assert_eq!(matches!(transfer.h273_code(), 16 | 18), transfer.is_hdr());
        let png = frame
            .encode_image(&options(ImageFormat::Png).hdr(HdrPolicy::CodeValues))
            .unwrap();
        let chunks = png_chunks(&png);
        let (_, tag) = chunks.iter().find(|(kind, _)| kind == b"cICP").unwrap();
        assert_eq!(tag, &[9, transfer.h273_code(), 0, 1]);
    }
}

#[test]
fn codecs_admit_colors_only_when_they_can_write_the_required_tag() {
    use crate::{ColorPrimaries, FrameDefect, InputDefect, TransferFunction};

    for (metadata, primaries, transfer, tag) in [
        ("", None, None, None),
        (
            r#"<ndi_color_info primaries="bt_709" transfer="bt_709"/>"#,
            Some(ColorPrimaries::Bt709),
            Some(TransferFunction::Bt709),
            None,
        ),
        (
            r#"<ndi_color_info primaries="bt_2020" transfer="bt_2020"/>"#,
            Some(ColorPrimaries::Bt2020),
            Some(TransferFunction::Bt2020),
            Some([9, 1, 0, 1]),
        ),
        (
            r#"<ndi_color_info primaries="bt_2020"/>"#,
            Some(ColorPrimaries::Bt2020),
            None,
            Some([9, 1, 0, 1]),
        ),
        (
            r#"<ndi_color_info primaries="bt_2020" transfer="bt_2100_pq"/>"#,
            Some(ColorPrimaries::Bt2020),
            Some(TransferFunction::Pq),
            Some([9, 16, 0, 1]),
        ),
        (
            r#"<ndi_color_info transfer="bt_2100_hlg"/>"#,
            None,
            Some(TransferFunction::Hlg),
            Some([2, 18, 0, 1]),
        ),
    ] {
        let frame = VideoFrame::builder()
            .resolution(4, 2)
            .pixel_format(PixelFormat::Uyvy)
            .metadata(metadata)
            .build()
            .unwrap();
        let hdr = transfer.filter(|transfer| transfer.is_hdr());
        for policy in [HdrPolicy::Refuse, HdrPolicy::CodeValues] {
            for format in ImageFormat::ALL {
                let image = frame.encode_image(&options(format).hdr(policy));
                if let Some(expected) = hdr.filter(|_| policy == HdrPolicy::Refuse) {
                    assert!(matches!(
                        image,
                        Err(Error::InvalidFrame(FrameDefect::HdrRefused { transfer }))
                            if transfer == expected
                    ));
                } else if format == ImageFormat::Png {
                    let image = image.unwrap();
                    let actual = png_chunks(&image)
                        .into_iter()
                        .find_map(|(kind, payload)| (kind == *b"cICP").then_some(payload));
                    assert_eq!(actual.as_deref(), tag.as_ref().map(<[_; 4]>::as_slice));
                } else if tag.is_some() {
                    assert!(matches!(
                        image,
                        Err(Error::InvalidInput(InputDefect::ColorTagNeedsPng {
                            codec, primaries: actual_primaries, transfer: actual_transfer,
                        })) if codec == format.info().codec
                            && actual_primaries == primaries && actual_transfer == transfer
                    ));
                } else {
                    assert!(image.is_ok(), "{format:?} {policy:?} {metadata}");
                }
            }
        }
    }
}

#[test]
fn every_image_format_has_its_documented_quality_bounds() {
    for (format, expected) in [
        (ImageFormat::Png, None),
        (ImageFormat::Jpeg(85), Some((85, 1..=100))),
        (ImageFormat::WebpLossless, None),
        (ImageFormat::WebpLossy(75), Some((75, 0..=100))),
    ] {
        assert_eq!(format.quality(), expected);
    }
}

#[test]
fn hdr_frames_are_refused_by_default_in_every_format() {
    for format in PixelFormat::ALL {
        for (transfer, name) in [("bt_2100_pq", "PQ"), ("bt_2100_hlg", "HLG")] {
            let metadata = format!("<ndi_color_info transfer=\"{transfer}\" primaries=\"bt_2100\" matrix=\"bt_2100\"/>");
            let frame = VideoFrame::builder()
                .resolution(2, 2)
                .pixel_format(format)
                .metadata(metadata.as_str())
                .build()
                .unwrap();
            for shortcut in [
                frame.encode_image(&crate::image_encoding::ImageOptions::new(
                    crate::image_encoding::ImageFormat::Png,
                )),
                frame.encode_image(&crate::image_encoding::ImageOptions::new(
                    crate::image_encoding::ImageFormat::Jpeg(85),
                )),
                frame.encode_image(&options(ImageFormat::WebpLossless)),
                frame.encode_image(&options(ImageFormat::WebpLossy(75))),
            ] {
                let message = invalid_frame(shortcut);
                assert!(
                    matches!(message,crate::FrameDefect::HdrRefused {transfer} if transfer == if name=="PQ" {crate::TransferFunction::Pq} else {crate::TransferFunction::Hlg}),
                    "{message}"
                );
            }
            let hdr = |format| options(format).hdr(HdrPolicy::CodeValues);
            for refused in [
                ImageFormat::Jpeg(85),
                ImageFormat::WebpLossless,
                ImageFormat::WebpLossy(75),
            ] {
                let message = invalid_input(frame.encode_image(&hdr(refused)));
                assert!(
                    matches!(message, crate::InputDefect::ColorTagNeedsPng {codec, primaries: Some(crate::ColorPrimaries::Bt2020), transfer: Some(transfer)} if codec == refused.info().codec && transfer == if name=="PQ" {crate::TransferFunction::Pq} else {crate::TransferFunction::Hlg}),
                    "{message}"
                );
            }
            let png = frame.encode_image(&hdr(ImageFormat::Png)).unwrap();
            let chunks = png_chunks(&png);
            let cicp = chunks.iter().find(|(kind, _)| kind == b"cICP").unwrap();
            assert_eq!(cicp.1, [9, if name == "PQ" { 16 } else { 18 }, 0, 1]);
            // The readable tag still decides under an override.
            let overridden = options(ImageFormat::Png).color(ColorPolicy::Override {
                matrix: YuvMatrix::Bt709,
                range: YuvRange::Limited,
            });
            invalid_frame(frame.encode_image(&overridden));
        }
    }
}

#[test]
fn cicp_tags_bt2020_and_hdr_pngs_before_their_image_data() {
    for (metadata, hdr, expected) in [
        (None, HdrPolicy::Refuse, None),
        (
            Some("<ndi_color_info primaries=\"bt_709\" transfer=\"bt_709\"/>"),
            HdrPolicy::Refuse,
            None,
        ),
        (
            Some("<ndi_color_info primaries=\"bt_601\"/>"),
            HdrPolicy::Refuse,
            None,
        ),
        (
            Some("<ndi_color_info transfer=\"bt_2020\"/>"),
            HdrPolicy::Refuse,
            None,
        ),
        (
            Some("<ndi_color_info primaries=\"bt_2020\"/>"),
            HdrPolicy::Refuse,
            Some([9, 1, 0, 1]),
        ),
        (
            Some("<ndi_color_info primaries=\"bt_2100\" transfer=\"bt_2020\"/>"),
            HdrPolicy::Refuse,
            Some([9, 1, 0, 1]),
        ),
        (
            Some("<ndi_color_info primaries=\"bt_2020\" transfer=\"bt_2100_pq\"/>"),
            HdrPolicy::CodeValues,
            Some([9, 16, 0, 1]),
        ),
        (
            Some("<ndi_color_info primaries=\"bt_709\" transfer=\"bt_2100_hlg\"/>"),
            HdrPolicy::CodeValues,
            Some([1, 18, 0, 1]),
        ),
        (
            Some("<ndi_color_info primaries=\"bt_601\" transfer=\"bt_2100_pq\"/>"),
            HdrPolicy::CodeValues,
            Some([6, 16, 0, 1]),
        ),
        (
            Some("<ndi_color_info transfer=\"bt_2100_hlg\"/>"),
            HdrPolicy::CodeValues,
            Some([2, 18, 0, 1]),
        ),
    ] {
        for (format, depth) in [
            (PixelFormat::P216, SampleDepth::Sixteen),
            (PixelFormat::Uyvy, SampleDepth::Eight),
            (PixelFormat::Rgbx, SampleDepth::Eight),
        ] {
            let mut builder = VideoFrame::builder().resolution(4, 2).pixel_format(format);
            if let Some(metadata) = metadata {
                builder = builder.metadata(metadata);
            }
            let frame = builder.build().unwrap();
            let png = frame
                .encode_image(&options(ImageFormat::Png).depth(depth).hdr(hdr))
                .unwrap();
            let chunks = png_chunks(&png);
            let kinds: Vec<[u8; 4]> = chunks.iter().map(|(kind, _)| *kind).collect();
            let cicp = kinds.iter().position(|kind| kind == b"cICP");
            match expected {
                None => assert_eq!(cicp, None, "{metadata:?}"),
                Some(bytes) => {
                    let at = cicp.unwrap();
                    assert_eq!(chunks[at].1, bytes, "{metadata:?}");
                    assert_eq!(kinds[0], *b"IHDR");
                    assert!(at < kinds.iter().position(|kind| kind == b"IDAT").unwrap());
                    let reader = ::png::Decoder::new(std::io::Cursor::new(&png))
                        .read_info()
                        .unwrap();
                    let read = reader.info().coding_independent_code_points.unwrap();
                    assert_eq!(
                        [
                            read.color_primaries,
                            read.transfer_function,
                            read.matrix_coefficients,
                            u8::from(read.is_video_full_range_image)
                        ],
                        bytes
                    );
                }
            }
        }
    }
}

#[test]
fn entity_declarations_do_not_change_image_color_or_hdr_policy() {
    let mut frame = VideoFrame::builder()
        .resolution(2, 2)
        .metadata("<ndi_metadata_group/>")
        .build()
        .unwrap();
    let jpeg = options(ImageFormat::Jpeg(85));
    let png = options(ImageFormat::Png);
    let expected_jpeg = frame.encode_image(&jpeg).unwrap();
    let expected_png = frame.encode_image(&png).unwrap();

    let declaration = r#"<!DOCTYPE ndi_metadata_group [<!ENTITY label "<ndi_color_info transfer='bt_2100_pq'/>">]>"#;
    frame
        .set_metadata(format!("{declaration}<ndi_metadata_group/>"))
        .unwrap();
    assert_eq!(frame.color_info().unwrap(), None);
    assert_eq!(frame.encode_image(&jpeg).unwrap(), expected_jpeg);
    assert_eq!(frame.encode_image(&png).unwrap(), expected_png);

    frame
        .set_metadata(format!(
            "{declaration}<ndi_metadata_group><ndi_color_info primaries='bt_2020' transfer='bt_2100_hlg'/></ndi_metadata_group>"
        ))
        .unwrap();
    assert_eq!(
        frame.color_info().unwrap().unwrap().transfer(),
        Some(crate::TransferFunction::Hlg)
    );
    let tagged_png = frame.encode_image(&png.hdr(HdrPolicy::CodeValues)).unwrap();
    let chunks = png_chunks(&tagged_png);
    let (_, cicp) = chunks.iter().find(|(kind, _)| kind == b"cICP").unwrap();
    assert_eq!(cicp, &[9, 18, 0, 1]);
}

#[test]
fn processing_instructions_do_not_change_image_color_or_hdr_policy() {
    for format in [PixelFormat::Uyvy, PixelFormat::Rgba] {
        let mut frame = VideoFrame::builder()
            .resolution(2, 2)
            .pixel_format(format)
            .build()
            .unwrap();
        let formats = [
            ImageFormat::Png,
            ImageFormat::Jpeg(90),
            ImageFormat::WebpLossless,
            ImageFormat::WebpLossy(75),
        ];
        let expected = formats.map(|format| frame.encode_image(&options(format)).unwrap());
        for metadata in [
            "<ndi_metadata_group><?camera <ndi_color_info transfer='bt_2100_pq'/> ?></ndi_metadata_group>",
            "<ndi_metadata_group><?camera <ndi_color_info matrix='unknown'/> ?></ndi_metadata_group>",
        ] {
            frame.set_metadata(metadata).unwrap();
            for (format, expected) in formats.into_iter().zip(&expected) {
                assert_eq!(frame.encode_image(&options(format)).unwrap(), *expected);
            }
            assert_eq!(frame.color_info().unwrap(), None);
        }
    }
}

#[test]
fn unreadable_color_metadata_is_refused_unless_the_caller_overrides() {
    for format in [PixelFormat::Uyvy, PixelFormat::Rgba] {
        let frame = VideoFrame::builder()
            .resolution(2, 2)
            .pixel_format(format)
            .metadata("<ndi_color_info matrix=\"bt_9000\"/>")
            .build()
            .unwrap();
        assert!(frame.color_info().is_err());
        let message = invalid_frame(
            frame.encode_image(&crate::image_encoding::ImageOptions::new(
                crate::image_encoding::ImageFormat::Png,
            )),
        );
        assert!(
            matches!(
                message,
                crate::FrameDefect::ColorMetadata {
                    issue: crate::ColorMetadataDefect::UndefinedValue,
                    ..
                }
            ),
            "{message}"
        );
        let overridden = options(ImageFormat::Png).color(ColorPolicy::Override {
            matrix: YuvMatrix::Bt709,
            range: YuvRange::Limited,
        });
        let png = frame.encode_image(&overridden).unwrap();
        assert!(png_chunks(&png).iter().all(|(kind, _)| kind != b"cICP"));
    }
}

#[test]
fn xml_color_attribute_spellings_preserve_output_and_syntax_errors_refuse_it() {
    let mut frame = VideoFrame::builder()
        .resolution(2, 2)
        .pixel_format(PixelFormat::Uyvy)
        .metadata("<ndi_color_info matrix='bt_709'/>")
        .build()
        .unwrap();
    let expected_color = frame.color_info().unwrap().unwrap();
    assert_eq!(expected_color.matrix(), Some(YuvMatrix::Bt709));
    let formats = [ImageFormat::Png, ImageFormat::Jpeg(85)];
    let expected = formats.map(|format| frame.encode_image(&options(format)).unwrap());

    for metadata in [
        "<ndi_color_info matrix='bt_&#55;09'/>",
        "<ndi_color_info matrix=\"bt_&#x37;09\"/>",
    ] {
        frame.set_metadata(metadata).unwrap();
        assert_eq!(frame.color_info().unwrap(), Some(expected_color));
        for (format, expected) in formats.into_iter().zip(&expected) {
            assert_eq!(frame.encode_image(&options(format)).unwrap(), *expected);
        }
    }

    for (metadata, expected) in [
        (
            "<ndi_color_info primaries='bt_709'transfer='bt_709'/>",
            crate::ColorMetadataDefect::AttributeStart,
        ),
        (
            "<ndi_color_info matrix='bt_&#x37'/>",
            crate::ColorMetadataDefect::InvalidAttributeValue,
        ),
    ] {
        frame.set_metadata(metadata).unwrap();
        for format in formats {
            let mut output = Vec::new();
            let defect = invalid_frame(frame.encode_image_to(&options(format), &mut output));
            assert!(
                matches!(defect, crate::FrameDefect::ColorMetadata { issue, .. } if issue == expected)
            );
            assert!(output.is_empty());
        }
    }
}

#[test]
fn withheld_color_metadata_is_refused_by_every_encoder_before_output() {
    for format in [PixelFormat::Uyvy, PixelFormat::Rgba] {
        let frame = VideoFrame::builder()
            .resolution(2, 2)
            .pixel_format(format)
            .build()
            .unwrap();
        for status in [
            crate::FrameMetadataStatus::NotUtf8,
            crate::FrameMetadataStatus::Unterminated,
        ] {
            let source = || {
                let mut source = Source::new(&frame);
                source.metadata = crate::color_info::Metadata::new(
                    crate::frames::FrameMetadataRef::Withheld(match status {
                        crate::FrameMetadataStatus::NotUtf8 => {
                            crate::frames::MetadataWithheld::NotUtf8
                        }
                        crate::FrameMetadataStatus::Unterminated => {
                            crate::frames::MetadataWithheld::Unterminated
                        }
                        _ => unreachable!(),
                    }),
                );
                source
            };
            for output_format in [
                ImageFormat::Png,
                ImageFormat::Jpeg(85),
                ImageFormat::WebpLossless,
                ImageFormat::WebpLossy(75),
            ] {
                let sdk = options(output_format);
                let mut out = Recorder {
                    written: 0,
                    fail_after: None,
                };
                let message = invalid_frame(super::encode_to(source(), &sdk, &mut out));
                assert!(
                    matches!(message, crate::FrameDefect::ColorMetadataWithheld {status:found} if found==status),
                    "{message}"
                );

                assert_eq!(out.written, 0);
                invalid_frame(super::encode(source(), &sdk));
                invalid_frame(super::encode_data_url(source(), &sdk));
                let mut workspace = crate::image_encoding::ImageWorkspace::new();
                invalid_frame(workspace.encode_source(source(), &sdk));
                assert_eq!(workspace.retained_bytes(), 0);

                let overridden = sdk.color(ColorPolicy::Override {
                    matrix: YuvMatrix::Bt709,
                    range: YuvRange::Limited,
                });
                let expected = frame.encode_image(&overridden).unwrap();
                let actual = super::encode(source(), &overridden).unwrap();
                assert_eq!(actual, expected);
                let mut output = Vec::new();
                super::encode_to(source(), &overridden, &mut output).unwrap();
                assert_eq!(output, expected);
                assert_eq!(
                    super::encode_data_url(source(), &overridden).unwrap(),
                    frame.encode_image_data_url(&overridden).unwrap()
                );
                assert_eq!(
                    workspace.encode_source(source(), &overridden).unwrap(),
                    expected
                );
                if output_format == ImageFormat::Png {
                    assert!(png_chunks(&actual).iter().all(|(kind, _)| kind != b"cICP"));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Option checks, sizes and writers
// ---------------------------------------------------------------------------

/// The error a [`Recorder`] fails with, which the caller must get back as
/// it is.
#[derive(Debug)]
struct DiskFull;

impl std::fmt::Display for DiskFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("disk full")
    }
}

impl std::error::Error for DiskFull {}

/// A writer that counts what it is given and can fail after a limit.
struct Recorder {
    written: usize,
    fail_after: Option<usize>,
}

impl std::io::Write for Recorder {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self
            .fail_after
            .is_some_and(|limit| self.written + buf.len() > limit)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                DiskFull,
            ));
        }
        self.written += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn every_writer_encode_reports_final_flush_and_buffered_write_failures() {
    struct FlushFails;
    impl std::io::Write for FlushFails {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                DiskFull,
            ))
        }
    }

    let frame = VideoFrame::builder()
        .resolution(2, 2)
        .pixel_format(PixelFormat::Rgba)
        .data(vec![127; 16])
        .build()
        .unwrap();
    let mut workspace = crate::image_encoding::ImageWorkspace::new();
    for options in [
        options(ImageFormat::Png),
        options(ImageFormat::Png).depth(SampleDepth::Sixteen),
        options(ImageFormat::Jpeg(85)),
        options(ImageFormat::WebpLossless),
        options(ImageFormat::WebpLossy(75)),
    ] {
        let assert_error = |result: crate::Result<()>| match result {
            Err(Error::Io(error)) => {
                assert_eq!(error.kind(), std::io::ErrorKind::StorageFull, "{options:?}");
                assert!(error.get_ref().is_some_and(|inner| inner.is::<DiskFull>()));
            }
            result => panic!("{options:?}: expected the original writer error, got {result:?}"),
        };
        assert_error(frame.encode_image_to(&options, FlushFails));
        assert_error(workspace.encode_to(&frame, &options, FlushFails));

        // Every byte stays buffered until the encode's final flush. Dropping
        // this writer by value used to discard the sink's failure for JPEG/WebP.
        assert!(frame.encode_image(&options).unwrap().len() < 8192);
        let buffered = || {
            std::io::BufWriter::new(Recorder {
                written: 0,
                fail_after: Some(0),
            })
        };
        assert_error(frame.encode_image_to(&options, buffered()));
        assert_error(workspace.encode_to(&frame, &options, buffered()));
    }
}

#[test]
fn conflicting_options_are_refused_before_anything_is_written() {
    use crate::{ImageCodecKind, ImageSettingKind, InputDefect};

    let frame = random_codes(PixelFormat::P216, 4, 2, 1).frame(None);
    let cases = [
        (
            options(ImageFormat::Jpeg(0)),
            Some((ImageSettingKind::Quality, 0, 1, 100)),
        ),
        (
            options(ImageFormat::Jpeg(101)),
            Some((ImageSettingKind::Quality, 101, 1, 100)),
        ),
        (
            options(ImageFormat::Jpeg(255)),
            Some((ImageSettingKind::Quality, 255, 1, 100)),
        ),
        (
            options(ImageFormat::WebpLossy(101)),
            Some((ImageSettingKind::Quality, 101, 0, 100)),
        ),
        (
            options(ImageFormat::WebpLossy(255)),
            Some((ImageSettingKind::Quality, 255, 0, 100)),
        ),
        (
            options(ImageFormat::WebpLossy(75)).webp_effort(7),
            Some((ImageSettingKind::Effort, 7, 0, 6)),
        ),
        (
            options(ImageFormat::WebpLossy(75)).webp_effort(255),
            Some((ImageSettingKind::Effort, 255, 0, 6)),
        ),
        (
            options(ImageFormat::Jpeg(85)).depth(SampleDepth::Sixteen),
            None,
        ),
        (
            options(ImageFormat::WebpLossless).depth(SampleDepth::Sixteen),
            None,
        ),
        (
            options(ImageFormat::WebpLossy(75)).depth(SampleDepth::Sixteen),
            None,
        ),
    ];
    for (options, bad_setting) in cases {
        let mut out = Recorder {
            written: 0,
            fail_after: None,
        };
        let message = invalid_input(frame.encode_image_to(&options, &mut out));
        let codec = options.format.info().codec;
        let expected = match bad_setting {
            Some((setting, value, minimum, maximum)) => InputDefect::ImageSetting {
                codec,
                setting,
                value,
                minimum,
                maximum,
            },
            None => InputDefect::SixteenBitNeedsPng { codec },
        };
        assert_eq!(message, expected);
        assert_eq!(out.written, 0, "{options:?}");
    }
    for quality in [0, 101] {
        assert!(matches!(
            invalid_input(
                frame.encode_image(&crate::image_encoding::ImageOptions::new(
                    crate::image_encoding::ImageFormat::Jpeg(quality)
                ))
            ),
            InputDefect::ImageSetting { codec: ImageCodecKind::Jpeg, setting: ImageSettingKind::Quality, value, .. } if value == quality
        ));
        assert!(matches!(
            invalid_input(
                frame.encode_image_data_url(&crate::image_encoding::ImageOptions::new(
                    ImageFormat::Jpeg(quality)
                ))
            ),
            InputDefect::ImageSetting { codec: ImageCodecKind::Jpeg, setting: ImageSettingKind::Quality, value, .. } if value == quality
        ));
    }
    // Quality is checked before the frame: even an HDR frame reports it.
    let hdr = VideoFrame::builder()
        .resolution(2, 2)
        .metadata("<ndi_color_info transfer=\"bt_2100_pq\"/>")
        .build()
        .unwrap();
    invalid_input(hdr.encode_image(&crate::image_encoding::ImageOptions::new(
        crate::image_encoding::ImageFormat::Jpeg(0),
    )));
    invalid_input(hdr.encode_image(&options(ImageFormat::WebpLossy(101))));
    invalid_input(hdr.encode_image(&options(ImageFormat::WebpLossy(75)).webp_effort(7)));
    // Codec-specific settings remain available when switching formats.
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg(85),
        ImageFormat::WebpLossless,
    ] {
        frame
            .encode_image(&options(format).webp_effort(255).webp_sharp_yuv(false))
            .unwrap();
    }
    // The PNG compression level is no error for JPEG or WebP.
    for format in [
        ImageFormat::Jpeg(85),
        ImageFormat::WebpLossless,
        ImageFormat::WebpLossy(75),
    ] {
        frame
            .encode_image(&options(format).png_compression(PngCompression::High))
            .unwrap();
    }
}

#[test]
fn images_larger_than_their_codec_allows_are_refused_naming_the_dimension() {
    let wide = VideoFrame::builder()
        .resolution(65_536, 2)
        .pixel_format(PixelFormat::Uyvy)
        .build()
        .unwrap();
    assert!(matches!(
        invalid_frame(wide.encode_image(&crate::image_encoding::ImageOptions::new(
            crate::image_encoding::ImageFormat::Jpeg(85)
        ))),
        crate::FrameDefect::ImageDimension {
            codec: crate::ImageCodecKind::Jpeg,
            dimension: crate::ImageAxisKind::Width,
            length: 65536,
            ..
        }
    ));
    // Reduced, it fits.
    let jpeg = wide
        .encode_image(&options(ImageFormat::Jpeg(85)).downscale(Downscale::Half))
        .unwrap();
    assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    let tall = VideoFrame::builder()
        .resolution(2, 65_536)
        .pixel_format(PixelFormat::Nv12)
        .build()
        .unwrap();
    assert!(matches!(
        invalid_frame(tall.encode_image(&crate::image_encoding::ImageOptions::new(
            crate::image_encoding::ImageFormat::Jpeg(85)
        ))),
        crate::FrameDefect::ImageDimension {
            codec: crate::ImageCodecKind::Jpeg,
            dimension: crate::ImageAxisKind::Height,
            length: 65536,
            ..
        }
    ));
    let webp = VideoFrame::builder()
        .resolution(16_386, 1)
        .pixel_format(PixelFormat::Uyvy)
        .build()
        .unwrap();
    assert!(matches!(
        invalid_frame(webp.encode_image(&options(ImageFormat::WebpLossless))),
        crate::FrameDefect::ImageDimension {
            codec: crate::ImageCodecKind::Webp,
            dimension: crate::ImageAxisKind::Width,
            length: 16386,
            ..
        }
    ));
    webp.encode_image(&options(ImageFormat::WebpLossless).downscale(Downscale::Half))
        .unwrap();
    // Lossless permits 16384; VP8's 14-bit dimension stops at 16383.
    for (width, height, dimension) in [(16_384, 1, "width"), (2, 16_384, "height")] {
        let frame = VideoFrame::builder()
            .resolution(width, height)
            .build()
            .unwrap();
        let mut out = Recorder {
            written: 0,
            fail_after: None,
        };
        let message =
            invalid_frame(frame.encode_image_to(&options(ImageFormat::WebpLossy(75)), &mut out));
        assert!(
            matches!(message,crate::FrameDefect::ImageDimension {codec:crate::ImageCodecKind::Webp,dimension:found,length:16384,..} if found == if dimension=="width" {crate::ImageAxisKind::Width} else {crate::ImageAxisKind::Height}),
            "{message}"
        );
        assert_eq!(out.written, 0);
        frame
            .encode_image(&options(ImageFormat::WebpLossless))
            .unwrap();
        frame
            .encode_image(&options(ImageFormat::WebpLossy(75)).downscale(Downscale::Half))
            .unwrap();
    }
    let frame = VideoFrame::builder().resolution(32_766, 2).build().unwrap();
    let image = frame
        .encode_image(&options(ImageFormat::WebpLossy(75)).downscale(Downscale::Half))
        .unwrap();
    assert_eq!(decode_webp(&image).width, 16_383);
}

#[test]
fn a_failing_writer_is_reported_as_its_own_io_error() {
    let frame = random_codes(PixelFormat::Uyvy, 256, 64, 1).frame(None);
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg(85),
        ImageFormat::WebpLossless,
        ImageFormat::WebpLossy(75),
    ] {
        // In the header, and halfway through the image data.
        let len = frame.encode_image(&options(format)).unwrap().len();
        for fail_after in [0, 40, len / 2] {
            let mut out = Recorder {
                written: 0,
                fail_after: Some(fail_after),
            };
            match frame.encode_image_to(&options(format), &mut out) {
                Err(Error::Io(error)) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                    assert!(
                        error.get_ref().is_some_and(|inner| inner.is::<DiskFull>()),
                        "{format:?} after {fail_after}: not the writer's own error: {error:?}"
                    );
                }
                other => panic!("{format:?} after {fail_after}: {other:?}"),
            }
        }
    }
}

#[test]
fn reduced_images_are_the_block_averages_of_the_full_image() {
    for format in [
        PixelFormat::Uyva,
        PixelFormat::Nv12,
        PixelFormat::Bgra,
        PixelFormat::Nb4g,
    ] {
        let (width, height) = (22usize, 14usize);
        let frame = VideoFrame::builder()
            .resolution(width as u32, height as u32)
            .pixel_format(format)
            .data(any_frame_bytes(format, width, height, 77))
            .build()
            .unwrap();
        let full = decode_png(
            &frame
                .encode_image(&crate::image_encoding::ImageOptions::new(
                    crate::image_encoding::ImageFormat::Png,
                ))
                .unwrap(),
        );
        for (downscale, size) in [
            (Downscale::Half, 2),
            (Downscale::Quarter, 4),
            (Downscale::Eighth, 8),
        ] {
            let reduced = decode_png(
                &frame
                    .encode_image(&options(ImageFormat::Png).downscale(downscale))
                    .unwrap(),
            );
            let (rw, rh) = (width.div_ceil(size), height.div_ceil(size));
            assert_eq!((reduced.width as usize, reduced.height as usize), (rw, rh));
            let channels = full.channels;
            assert_eq!(reduced.channels, channels);
            for by in 0..rh {
                for bx in 0..rw {
                    let pixels: Vec<&[u16]> = (by * size..((by + 1) * size).min(height))
                        .flat_map(|y| {
                            (bx * size..((bx + 1) * size).min(width)).map(move |x| (x, y))
                        })
                        .map(|(x, y)| &full.samples[(y * width + x) * channels..][..channels])
                        .collect();
                    let count = pixels.len() as u64;
                    let alpha: u64 = pixels
                        .iter()
                        .filter_map(|p| p.get(3))
                        .map(|&alpha| u64::from(alpha))
                        .sum();
                    let expected: Vec<u16> = (0..channels)
                        .map(|c| {
                            let mean = |sum: u64, n: u64| ((sum + n / 2) / n) as u16;
                            if c == 3 {
                                mean(alpha, count)
                            } else if alpha > 0 {
                                mean(
                                    pixels
                                        .iter()
                                        .map(|p| u64::from(p[c]) * u64::from(p[3]))
                                        .sum(),
                                    alpha,
                                )
                            } else {
                                mean(pixels.iter().map(|p| u64::from(p[c])).sum(), count)
                            }
                        })
                        .collect();
                    assert_eq!(
                        &reduced.samples[(by * rw + bx) * channels..][..channels],
                        expected,
                        "{format:?} {downscale:?} {bx},{by}"
                    );
                }
            }
            let jpeg = frame
                .encode_image(&options(ImageFormat::Jpeg(85)).downscale(downscale))
                .unwrap();
            let webp = decode_webp(
                &frame
                    .encode_image(&options(ImageFormat::WebpLossless).downscale(downscale))
                    .unwrap(),
            );
            assert_eq!((webp.width as usize, webp.height as usize), (rw, rh));
            assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        }
    }
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

#[test]
fn downscale_sums_allocation_failure_precedes_output_and_row_access() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            super::FAIL_SCRATCH_RESERVATION.with(|fail| fail.set(false));
        }
    }
    for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
        let frame = VideoFrame::builder()
            .resolution(4, 2)
            .pixel_format(PixelFormat::Rgba)
            .data(vec![0; 32])
            .build()
            .unwrap();
        let options = options(ImageFormat::Png)
            .depth(depth)
            .downscale(Downscale::Half);
        let mut output = Recorder {
            written: 0,
            fail_after: None,
        };
        let _reset = Reset;
        super::FAIL_SCRATCH_RESERVATION.with(|fail| fail.set(true));
        let (result, rows) = super::read::count_rows(|| {
            super::encode_to(Source::new(&frame), &options, &mut output)
        });
        assert!(matches!(
            result,
            Err(Error::AllocationFailed(crate::AllocationFailure {
                kind: crate::AllocationKind::ImageScratch,
                bytes: Some(bytes),
            })) if bytes == if depth == SampleDepth::Eight { 32 } else { 64 }
        ));
        assert_eq!(output.written, 0);
        assert_eq!(rows, 0);
    }
}

/// Compare these fingerprints between a reference revision and an encoder
/// refactor, including partial edge blocks and every source pixel layout.
#[test]
#[ignore = "manual byte-for-byte compatibility comparison between revisions"]
fn image_encoding_compatibility_fingerprints() {
    for format in PixelFormat::ALL {
        let height = if matches!(
            format,
            PixelFormat::I420 | PixelFormat::Yv12 | PixelFormat::Nv12
        ) {
            10
        } else {
            11
        };
        let frame = VideoFrame::builder()
            .resolution(18, height)
            .pixel_format(format)
            .data(any_frame_bytes(format, 18, height as usize, 0x5eed))
            .build()
            .unwrap();
        for reduction in [
            Downscale::Off,
            Downscale::Half,
            Downscale::Quarter,
            Downscale::Eighth,
        ] {
            for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
                for options in every_output() {
                    let options = options.downscale(reduction).alpha(alpha);
                    let image = frame.encode_image(&options).unwrap();
                    eprintln!("compat,{format:?},{options:?},{:02x?}", sha256(&image));
                }
            }
        }
    }
}

#[test]
fn workspace_reuses_conversion_capacity_across_formats_sizes_and_failures() {
    let mut workspace = crate::image_encoding::ImageWorkspace::new();
    assert_eq!(workspace.retained_bytes(), 0);
    for (width, height, seed) in [(34, 18, 7), (18, 6, 89), (2, 2, 42)] {
        for format in PixelFormat::ALL {
            let bytes = any_frame_bytes(format, width, height, seed);
            let input = padded(format, width as u32, height as u32, &bytes, 16);
            let frame = input.frame();
            for options in every_output() {
                let expected = frame.encode_image(&options).unwrap();
                assert_eq!(workspace.encode(&frame, &options).unwrap(), expected);
                let mut output = Vec::new();
                workspace.encode_to(&frame, &options, &mut output).unwrap();
                assert_eq!(output, expected, "{format:?} {options:?}");
                let error = workspace
                    .encode_to(
                        &frame,
                        &options,
                        Recorder {
                            written: 0,
                            fail_after: Some(0),
                        },
                    )
                    .unwrap_err();
                assert!(matches!(error, Error::Io(_)));
                assert_eq!(workspace.encode(&frame, &options).unwrap(), expected);
            }
        }
    }
    assert!(workspace.retained_bytes() > 0);
    let frame = VideoFrame::builder()
        .resolution(2, 2)
        .data(vec![255; 16])
        .build()
        .unwrap();
    let mut output = Vec::new();
    assert!(workspace
        .encode_to(&frame, &options(ImageFormat::Jpeg(0)), &mut output)
        .is_err());
    assert!(output.is_empty());
    workspace.release();
    assert_eq!(workspace.retained_bytes(), 0);
    assert_eq!(
        workspace
            .encode(&frame, &options(ImageFormat::Png))
            .unwrap(),
        frame
            .encode_image(&crate::image_encoding::ImageOptions::new(
                crate::image_encoding::ImageFormat::Png
            ))
            .unwrap()
    );
}

#[test]
fn warm_workspace_conversion_does_not_allocate() {
    use crate::test_alloc::allocation_count;
    let mut workspace = crate::image_encoding::ImageWorkspace::new();
    for format in PixelFormat::ALL {
        for (width, height) in [(34, 18), (18, 6), (2, 2)] {
            let bytes = any_frame_bytes(format, width, height, 23);
            let input = padded(format, width as u32, height as u32, &bytes, 16);
            let frame = input.frame();
            let source = Source::new(&frame);
            for reduction in [
                Downscale::Off,
                Downscale::Half,
                Downscale::Quarter,
                Downscale::Eighth,
            ] {
                for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
                    for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
                        let options = options(ImageFormat::Png)
                            .depth(depth)
                            .alpha(alpha)
                            .downscale(reduction);
                        let plan = Plan::new(&source, &options).unwrap();
                        macro_rules! convert {
                            ($sample:ty, $sums:ident) => {
                                plan.with_pixels::<$sample, _>(&mut workspace.$sums, |pixels| {
                                    super::resize_scratch(
                                        &mut workspace.row,
                                        pixels.width()
                                            * plan.channels().count()
                                            * std::mem::size_of::<$sample>(),
                                    )?;
                                    for y in 0..pixels.height() {
                                        pixels.pack_row(y, plan.channels(), &mut workspace.row);
                                    }
                                    Ok(())
                                })
                                .unwrap()
                            };
                        }
                        if depth == SampleDepth::Eight {
                            convert!(u8, sums8);
                        } else {
                            convert!(u16, sums16);
                        }
                        let (_, allocations) = allocation_count(|| {
                            if depth == SampleDepth::Eight {
                                convert!(u8, sums8);
                            } else {
                                convert!(u16, sums16);
                            }
                        });
                        assert_eq!(allocations, 0, "{format:?} {options:?}");
                    }
                    for codec in [ImageFormat::WebpLossless, ImageFormat::WebpLossy(75)] {
                        let options = options(codec).alpha(alpha).downscale(reduction);
                        let plan = Plan::new(&source, &options).unwrap();
                        let shape = super::BufferedImageShape::new(
                            webp::MAX_LOSSLESS_DIMENSION,
                            plan.shape().width,
                            plan.shape().height,
                            plan.shape().channels,
                        )
                        .unwrap();
                        let mut convert = || {
                            plan.with_pixels::<u8, _>(&mut workspace.sums8, |pixels| {
                                webp::image_with(pixels, shape, &mut workspace.image)?;
                                Ok(())
                            })
                            .unwrap()
                        };
                        convert();
                        let (_, allocations) = allocation_count(convert);
                        assert_eq!(allocations, 0, "{format:?} {options:?}");
                    }
                }
            }
        }
    }
    workspace.release();
    let rgba = VideoFrame::builder()
        .resolution(2, 2)
        .pixel_format(PixelFormat::Rgba)
        .data(vec![255; 16])
        .build()
        .unwrap();
    for format in [
        ImageFormat::Png,
        ImageFormat::WebpLossless,
        ImageFormat::WebpLossy(75),
    ] {
        workspace.encode(&rgba, &options(format)).unwrap();
        assert_eq!(
            workspace.retained_bytes(),
            0,
            "eligible RGBA should still be borrowed"
        );
    }
}

/// Conversion allocates at most one output row, never in proportion to the
/// frame's height, apart from WebP's one buffer of exactly the image.
#[test]
fn conversion_scratch_is_bounded_and_webp_holds_exactly_the_image() {
    use crate::test_alloc::{allocation_count, peak_bytes};
    let width = 18usize;
    for format in PixelFormat::ALL {
        for height in [2usize, 18, 258] {
            let frame = VideoFrame::builder()
                .resolution(width as u32, height as u32)
                .pixel_format(format)
                .data(any_frame_bytes(format, width, height, 8))
                .build()
                .unwrap();
            let source = || Source::new(&frame);
            for downscale in [
                Downscale::Off,
                Downscale::Half,
                Downscale::Quarter,
                Downscale::Eighth,
            ] {
                let shift = downscale.shift();
                let reduced = (width.div_ceil(1 << shift), height.div_ceil(1 << shift));
                for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
                    let channels = if alpha.keeps_alpha() && format.info().has_alpha() {
                        4
                    } else {
                        3
                    };
                    // PNG at both depths: the pipeline allocates only the
                    // downscale sums, then one row of scratch serves every row.
                    for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
                        let options = options(ImageFormat::Png)
                            .alpha(alpha)
                            .depth(depth)
                            .downscale(downscale);
                        let source = source();
                        let plan = Plan::new(&source, &options).unwrap();
                        let bytes_per_sample = if depth == SampleDepth::Eight { 1 } else { 2 };
                        let sums = if shift == 0 {
                            0
                        } else {
                            reduced.0 * 16 * bytes_per_sample
                        };
                        let check = |allocations: usize, peak: usize| {
                            assert_eq!(
                                allocations,
                                usize::from(shift > 0),
                                "{format:?} {height} {options:?}"
                            );
                            assert_eq!(peak, sums, "{format:?} {height} {options:?}");
                        };
                        let row_len = reduced.0 * channels * bytes_per_sample;
                        if depth == SampleDepth::Eight {
                            let ((mut pixels, allocations), peak) =
                                peak_bytes(|| allocation_count(|| plan.pixels::<u8>()));
                            check(allocations, peak);
                            let borrowed = pixels.direct_rgba().is_some();
                            assert_eq!(
                                borrowed,
                                format == PixelFormat::Rgba
                                    && alpha == AlphaMode::Keep
                                    && shift == 0
                            );
                            let (mut row, allocations) =
                                allocation_count(|| row_buffer::<u8>(reduced.0, channels));
                            assert_eq!(
                                (allocations, row.len(), row.capacity()),
                                (1, row_len, row_len)
                            );
                            let (_, allocations) = allocation_count(|| {
                                (0..reduced.1).for_each(|y| {
                                    pixels.pack_row(y, plan.shape().channels, &mut row)
                                })
                            });
                            assert_eq!(allocations, 0, "{format:?} {height} {options:?}");
                        } else {
                            let ((mut pixels, allocations), peak) =
                                peak_bytes(|| allocation_count(|| plan.pixels::<u16>()));
                            check(allocations, peak);
                            assert!(pixels.direct_rgba().is_none());
                            let mut row = row_buffer::<u16>(reduced.0, channels);
                            assert_eq!(row.len(), row_len);
                            let (_, allocations) = allocation_count(|| {
                                (0..reduced.1).for_each(|y| {
                                    pixels.pack_row(y, plan.shape().channels, &mut row)
                                })
                            });
                            assert_eq!(allocations, 0, "{format:?} {height} {options:?}");
                        }
                    }
                    // WebP: one buffer of exactly the image, unless the
                    // frame's RGBA is read in place.
                    for (format, channels) in [
                        (ImageFormat::WebpLossless, channels),
                        (ImageFormat::WebpLossy(75), 4),
                    ] {
                        let options = options(format).alpha(alpha).downscale(downscale);
                        let source = source();
                        let plan = Plan::new(&source, &options).unwrap();
                        let mut pixels = plan.pixels::<u8>();
                        let ((image, allocations), peak) = peak_bytes(|| {
                            allocation_count(|| {
                                webp::image(
                                    &mut pixels,
                                    super::BufferedImageShape::new(
                                        webp::MAX_LOSSLESS_DIMENSION,
                                        plan.shape().width,
                                        plan.shape().height,
                                        plan.shape().channels,
                                    )
                                    .unwrap(),
                                )
                            })
                        });
                        let len = reduced.0 * reduced.1 * channels;
                        let borrowed = matches!(image, std::borrow::Cow::Borrowed(_));
                        let expected_allocation = if borrowed { 0 } else { len };
                        assert_eq!(
                            (allocations, peak, image.len()),
                            (usize::from(!borrowed), expected_allocation, len),
                            "{format:?} {height} {options:?}"
                        );
                        assert!(
                            !borrowed
                                || source.format == PixelFormat::Rgba
                                    && alpha == AlphaMode::Keep
                                    && shift == 0
                        );
                    }
                }
                // JPEG: pixels convert straight into the codec's component
                // rows, so with those reserved nothing is allocated.
                let options = options(ImageFormat::Jpeg(85)).downscale(downscale);
                let source = source();
                let plan = Plan::new(&source, &options).unwrap();
                let mut pixels = plan.pixels::<u8>();
                let (width, height) = (pixels.width() as u16, pixels.height() as u16);
                let mut cache = vec![0; plan.shape().row_bytes];
                let rows = jpeg::Rows::new(&mut pixels, width, height, &mut cache);
                let mut buffers = std::array::from_fn(|_| Vec::with_capacity(reduced.0));
                let (_, allocations) = allocation_count(|| {
                    for y in (0..height).chain([height - 1]) {
                        buffers.iter_mut().for_each(Vec::clear);
                        jpeg_encoder::ImageBuffer::fill_buffers(&rows, y, &mut buffers);
                        assert_eq!(buffers[0].len(), reduced.0);
                    }
                });
                assert_eq!(allocations, 0, "{format:?} {height} {options:?}");
            }
        }
    }
}

/// Public workspace/convenience comparison. The warmed scratch predates peak
/// tracking and is reported separately; RSS includes the entire test process.
#[test]
#[ignore = "manual workspace allocations, retained memory and public encode timing"]
fn workspace_resources() {
    use crate::test_alloc::{allocation_count, peak_bytes};
    use std::{hint::black_box, time::Instant};
    let rss = || {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmRSS:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|s| s.parse::<usize>().ok())
            })
            .unwrap_or(0)
    };
    for (width, height) in [(1920, 1080), (3840, 2160)] {
        let rgba = content_rgba("photographic", width, height, None);
        let input = padded(PixelFormat::Bgra, width as u32, height as u32, &rgba, 16);
        let frame = input.frame();
        for (name, options) in [
            (
                "png",
                options(ImageFormat::Png).png_compression(PngCompression::Fast),
            ),
            ("webp", options(ImageFormat::WebpLossless)),
            (
                "webp-quarter",
                options(ImageFormat::WebpLossless).downscale(Downscale::Quarter),
            ),
            (
                "webp-lossy-fast",
                options(ImageFormat::WebpLossy(75))
                    .webp_effort(0)
                    .webp_sharp_yuv(false),
            ),
        ] {
            for warm in [false, true] {
                let mut workspace = crate::image_encoding::ImageWorkspace::new();
                black_box(workspace.encode(&frame, &options).unwrap());
                for sample in 0..3 {
                    if !warm {
                        workspace.release();
                    }
                    let retained_before = workspace.retained_bytes();
                    let rss_before = rss();
                    let start = Instant::now();
                    let ((image, allocations), peak) = peak_bytes(|| {
                        allocation_count(|| workspace.encode(&frame, &options).unwrap())
                    });
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    eprintln!("workspace,{width},{height},{name},{warm},{sample},{elapsed:.6},{allocations},{peak},{retained_before},{},{},{},{rss_before},{}", workspace.retained_bytes(), input.bytes.len(), image.len(), rss());
                    black_box(image);
                }
            }
        }
    }
}

/// Separates output Vec growth from codec allocations. Run on the reference
/// before changing output reservation, then on the candidate with the same inputs.
#[test]
#[ignore = "manual output growth, allocation and peak heap measurement"]
fn workspace_output_growth_resources() {
    use crate::test_alloc::{allocation_count, peak_bytes};
    use std::{io::Write, time::Instant};
    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        growths: usize,
    }
    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let capacity = self.bytes.capacity();
            self.bytes.extend_from_slice(bytes);
            self.growths += usize::from(self.bytes.capacity() != capacity);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    for (width, height) in [(1920, 1080), (3840, 2160)] {
        let rgba = content_rgba("photographic", width, height, None);
        let input = padded(PixelFormat::Bgra, width as u32, height as u32, &rgba, 16);
        let frame = input.frame();
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg(85),
            ImageFormat::WebpLossless,
        ] {
            for reduction in [Downscale::Off, Downscale::Eighth] {
                let options = options(format)
                    .png_compression(PngCompression::Fast)
                    .downscale(reduction);
                let mut workspace = crate::image_encoding::ImageWorkspace::new();
                let expected = workspace.encode(&frame, &options).unwrap();
                let mut output = Output::default();
                workspace.encode_to(&frame, &options, &mut output).unwrap();
                assert_eq!(output.bytes, expected);
                let retained = workspace.retained_bytes();
                let start = Instant::now();
                let ((image, allocations), peak) =
                    peak_bytes(|| allocation_count(|| workspace.encode(&frame, &options).unwrap()));
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(image, expected);
                eprintln!("output-growth,{width},{height},{format:?},{reduction:?},{},{},{},{allocations},{peak},{retained},{elapsed:.3}", image.len(), output.growths, output.bytes.capacity());
            }
        }
    }
}

/// Measure image settings and resource use on local hardware;
/// see `docs/image-encoding-performance.md` for interpretation:
///
/// `cargo test --release --lib --features image-encoding image_encoding_resources -- --ignored --nocapture`
///
/// `GRAFTON_NDI_PHOTO` and `GRAFTON_NDI_GRAPHICS` may each name a raw RGBA
/// file of 1920×1080 pixels, scaled to each size measured: a photograph, and
/// graphics. Without them synthetic stand-ins are used, which compress
/// differently. `GRAFTON_NDI_SIZES` may limit the sizes, as
/// `1920x1080,3840x2160`.
/// `GRAFTON_NDI_OUTPUTS` may select comma-separated output names, for example
/// `jpeg85,webp-lossy75,webp-lossy75-effort0,webp-lossy75-fast`.
#[test]
#[ignore = "Manual image encoding time and peak-allocation measurement"]
fn image_encoding_resources() {
    use crate::test_alloc::peak_bytes;
    use std::{hint::black_box, time::Instant};

    let input = |name: &str| std::env::var_os(name).map(|path| std::fs::read(path).unwrap());
    let (photo, graphics) = (input("GRAFTON_NDI_PHOTO"), input("GRAFTON_NDI_GRAPHICS"));
    let selected = std::env::var("GRAFTON_NDI_OUTPUTS").ok();
    let contents = std::env::var("GRAFTON_NDI_CONTENTS").ok();
    let formats = std::env::var("GRAFTON_NDI_FORMATS").ok();
    let dump = std::env::var_os("GRAFTON_NDI_IMAGE_DUMP").map(std::path::PathBuf::from);
    if let Some(path) = &dump {
        std::fs::create_dir_all(path).unwrap();
    }
    let sizes: Vec<(usize, usize)> = std::env::var("GRAFTON_NDI_SIZES")
        .unwrap_or_else(|_| "1920x1080,3840x2160,7680x4320".into())
        .split(',')
        .map(|size| {
            let (width, height) = size.split_once('x').unwrap();
            (width.parse().unwrap(), height.parse().unwrap())
        })
        .collect();
    eprintln!("source,content,width,height,output,median_ms,peak_encode_bytes,output_bytes");
    for (width, height) in sizes {
        for (content, input) in [
            ("photographic", &photo),
            ("graphics", &graphics),
            ("graphics-alpha", &graphics),
        ] {
            if contents
                .as_ref()
                .is_some_and(|selected| !selected.split(',').any(|name| name == content))
            {
                continue;
            }
            let rgba = content_rgba(content, width, height, input.as_deref());
            eprintln!(
                "input,{content},{width},{height},sha256={:02x?}",
                sha256(&rgba)
            );
            if let Some(path) = &dump {
                std::fs::write(path.join(format!("{content}-{width}x{height}.rgba")), &rgba)
                    .unwrap();
            }
            for format in [
                PixelFormat::Rgba,
                PixelFormat::Uyvy,
                PixelFormat::Nv12,
                PixelFormat::P216,
                PixelFormat::Na4g,
            ] {
                if formats.as_ref().is_some_and(|selected| {
                    !selected
                        .split(',')
                        .any(|name| name.eq_ignore_ascii_case(&format!("{format:?}")))
                }) {
                    continue;
                }
                let frame = frame_from_rgba(format, width, height, &rgba);
                let outputs = [
                    (
                        "png-fast",
                        options(ImageFormat::Png).png_compression(PngCompression::Fast),
                    ),
                    ("png-balanced", options(ImageFormat::Png)),
                    (
                        "png-high",
                        options(ImageFormat::Png).png_compression(PngCompression::High),
                    ),
                    (
                        "png16-fast",
                        options(ImageFormat::Png)
                            .depth(SampleDepth::Sixteen)
                            .png_compression(PngCompression::Fast),
                    ),
                    (
                        "png16-balanced",
                        options(ImageFormat::Png).depth(SampleDepth::Sixteen),
                    ),
                    ("jpeg85", options(ImageFormat::Jpeg(85))),
                    (
                        "jpeg85-average",
                        options(ImageFormat::Jpeg(85)).jpeg_average_chroma(true),
                    ),
                    ("webp", options(ImageFormat::WebpLossless)),
                    ("webp-lossy75", options(ImageFormat::WebpLossy(75))),
                    (
                        "webp-lossy75-effort0",
                        options(ImageFormat::WebpLossy(75)).webp_effort(0),
                    ),
                    (
                        "webp-lossy75-fast",
                        options(ImageFormat::WebpLossy(75))
                            .webp_effort(0)
                            .webp_sharp_yuv(false),
                    ),
                    (
                        "png-fast-half",
                        options(ImageFormat::Png)
                            .png_compression(PngCompression::Fast)
                            .downscale(Downscale::Half),
                    ),
                    (
                        "jpeg85-half",
                        options(ImageFormat::Jpeg(85)).downscale(Downscale::Half),
                    ),
                    (
                        "webp-half",
                        options(ImageFormat::WebpLossless).downscale(Downscale::Half),
                    ),
                    (
                        "webp-lossy75-half",
                        options(ImageFormat::WebpLossy(75)).downscale(Downscale::Half),
                    ),
                    (
                        "png-fast-eighth",
                        options(ImageFormat::Png)
                            .png_compression(PngCompression::Fast)
                            .downscale(Downscale::Eighth),
                    ),
                    (
                        "jpeg85-eighth",
                        options(ImageFormat::Jpeg(85)).downscale(Downscale::Eighth),
                    ),
                    (
                        "webp-eighth",
                        options(ImageFormat::WebpLossless).downscale(Downscale::Eighth),
                    ),
                    (
                        "webp-lossy75-eighth",
                        options(ImageFormat::WebpLossy(75)).downscale(Downscale::Eighth),
                    ),
                    (
                        "png-fast-quarter",
                        options(ImageFormat::Png)
                            .png_compression(PngCompression::Fast)
                            .downscale(Downscale::Quarter),
                    ),
                    (
                        "jpeg85-quarter",
                        options(ImageFormat::Jpeg(85)).downscale(Downscale::Quarter),
                    ),
                    (
                        "jpeg85-quarter-average",
                        options(ImageFormat::Jpeg(85))
                            .downscale(Downscale::Quarter)
                            .jpeg_average_chroma(true),
                    ),
                    (
                        "webp-quarter",
                        options(ImageFormat::WebpLossless).downscale(Downscale::Quarter),
                    ),
                    (
                        "webp-lossy75-quarter",
                        options(ImageFormat::WebpLossy(75)).downscale(Downscale::Quarter),
                    ),
                ];
                for (name, options) in outputs {
                    if selected
                        .as_ref()
                        .is_some_and(|selected| !selected.split(',').any(|output| output == name))
                    {
                        continue;
                    }
                    let slow = name.contains("balanced") || name.contains("high");
                    let runs = if slow || width > 3840 { 1 } else { 5 };
                    let mut times = Vec::new();
                    let (mut peak, mut len) = (0, 0);
                    black_box(frame.encode_image(&options).unwrap());
                    for sample in 0..runs {
                        let start = Instant::now();
                        let (image, bytes) =
                            peak_bytes(|| frame.encode_image(black_box(&options)).unwrap());
                        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                        times.push(elapsed);
                        peak = peak.max(bytes);
                        len = image.len();
                        eprintln!("sample,{format:?},{content},{width},{height},{name},{sample},{elapsed:.6},{bytes},{len}");
                        if sample == 0 {
                            if let Some(path) = &dump {
                                std::fs::write(
                                    path.join(format!(
                                        "{format:?}-{content}-{width}x{height}-{name}.image"
                                    )),
                                    &image,
                                )
                                .unwrap();
                            }
                        }
                        black_box(image);
                    }
                    times.sort_by(f64::total_cmp);
                    eprintln!(
                        "{format:?},{content},{width},{height},{name},{:.1},{peak},{len}",
                        times[times.len() / 2]
                    );
                }
            }
        }
    }
}

/// RGBA content for the measurement: a 1920×1080 input scaled to fit, or a
/// synthetic stand-in.
fn content_rgba(content: &str, width: usize, height: usize, input: Option<&[u8]>) -> Vec<u8> {
    let mut random = XorShift(0xBEEF);
    let mut out = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let mut pixel: [u8; 4] = match (content, input) {
                (_, Some(input)) => {
                    let (sx, sy) = (x * 1920 / width, y * 1080 / height);
                    input[(sy * 1920 + sx) * 4..][..4].try_into().unwrap()
                }
                ("photographic", None) => {
                    let noise = (random.next() % 24) as usize;
                    [
                        ((x * 255 / width + noise) % 256) as u8,
                        ((y * 255 / height + noise / 2) % 256) as u8,
                        (((x + y) * 128 / (width + height) + noise) % 256) as u8,
                        255,
                    ]
                }
                _ => {
                    let in_box = (x / 240 + y / 135) % 3 == 0;
                    let text = (x % 97 < 3 || y % 61 < 2) && (x / 500) % 2 == 0;
                    match (in_box, text) {
                        (_, true) => [255, 255, 255, 255],
                        (true, _) => [20, 60, 140, 255],
                        _ => [(x * 255 / width) as u8, 32, 64, 255],
                    }
                }
            };
            if content == "graphics-alpha" {
                pixel[3] = match (x / 31 + y / 23) % 4 {
                    0 => 0,
                    1 => 255,
                    _ => ((x * 17 + y * 29) % 256) as u8,
                };
            }
            out.extend_from_slice(&pixel);
        }
    }
    out
}

/// A frame of `format` showing `rgba`, converted with BT.709 limited range.
fn frame_from_rgba(format: PixelFormat, width: usize, height: usize, rgba: &[u8]) -> VideoFrame {
    if format == PixelFormat::Rgba {
        return VideoFrame::builder()
            .resolution(width as u32, height as u32)
            .pixel_format(format)
            .data(rgba.to_vec())
            .build()
            .unwrap();
    }
    let bits = sampling(format).bits;
    let s = sampling(format);
    let pixel = |x: usize, y: usize| {
        let p = &rgba[(y * width + x) * 4..][..3];
        forward(
            YuvMatrix::Bt709,
            YuvRange::Limited,
            bits,
            [p[0], p[1], p[2]],
        )
    };
    let cw = width >> s.h_shift;
    Codes::new(format, width, height, |site| match site {
        Site::Luma(i) => pixel(i % width, i / width)[0],
        Site::Cb(i) => pixel((i % cw) << s.h_shift, (i / cw) << s.v_shift)[1],
        Site::Cr(i) => pixel((i % cw) << s.h_shift, (i / cw) << s.v_shift)[2],
        Site::Alpha(_) => ((1u32 << bits) - 1) as u16,
    })
    .frame(None)
}

#[test]
fn png_scratch_failure_precedes_every_output_byte() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            super::FAIL_SCRATCH_RESERVATION.with(|fail| fail.set(false));
        }
    }
    for depth in [SampleDepth::Eight, SampleDepth::Sixteen] {
        for hdr in [false, true] {
            let frame = VideoFrame::builder()
                .resolution(2, 2)
                .pixel_format(PixelFormat::Bgra)
                .metadata(if hdr {
                    "<ndi_color_info primaries=\"bt_2020\" transfer=\"bt_2100_pq\"/>"
                } else {
                    ""
                })
                .build()
                .unwrap();
            let options = options(ImageFormat::Png)
                .depth(depth)
                .hdr(HdrPolicy::CodeValues);
            let mut output = Vec::new();
            let _reset = Reset;
            super::FAIL_SCRATCH_RESERVATION.with(|fail| fail.set(true));
            let error = crate::image_encoding::ImageWorkspace::new()
                .encode_to(&frame, &options, &mut output)
                .unwrap_err();
            assert!(matches!(
                error,
                Error::AllocationFailed(crate::AllocationFailure {
                    kind: crate::AllocationKind::ImageScratch,
                    ..
                })
            ));
            assert!(output.is_empty(), "{depth:?} HDR={hdr}");
        }
    }
}

#[test]
fn anamorphic_png_and_jpeg_tags_preserve_display_aspect() {
    for (width, height) in [(720, 480), (18, 11)] {
        for aspect in [4.0 / 3.0, 16.0 / 9.0] {
            // Exercise direct packed RGB JPEG and incremental YUV JPEG.
            for pixel_format in [PixelFormat::Rgba, PixelFormat::Uyvy] {
                let frame = VideoFrame::builder()
                    .resolution(width, height)
                    .pixel_format(pixel_format)
                    .picture_aspect_ratio(crate::PictureAspectRatio::new(aspect).unwrap())
                    .build()
                    .unwrap();
                for reduction in [
                    Downscale::Off,
                    Downscale::Half,
                    Downscale::Quarter,
                    Downscale::Eighth,
                ] {
                    let shape = (
                        super::reduced(width as usize, reduction.shift()),
                        super::reduced(height as usize, reduction.shift()),
                    );
                    let expected = f64::from(aspect) * shape.1 as f64 / shape.0 as f64;
                    let png = frame
                        .encode_image(&options(ImageFormat::Png).downscale(reduction))
                        .unwrap();
                    let reader = ::png::Decoder::new(std::io::Cursor::new(&png))
                        .read_info()
                        .unwrap();
                    let density = reader.info().pixel_dims.unwrap();
                    assert_eq!(density.unit, ::png::Unit::Unspecified);
                    let actual = f64::from(density.yppu) / f64::from(density.xppu);
                    assert!(
                        (actual / expected - 1.0).abs() < 0.001,
                        "PNG {shape:?} {actual} {expected}"
                    );
                    let jpeg = frame
                        .encode_image(&options(ImageFormat::Jpeg(85)).downscale(reduction))
                        .unwrap();
                    assert_eq!(&jpeg[6..11], b"JFIF\0");
                    assert_eq!(jpeg[13], 0);
                    let x = u16::from_be_bytes(jpeg[14..16].try_into().unwrap());
                    let y = u16::from_be_bytes(jpeg[16..18].try_into().unwrap());
                    let actual = f64::from(y) / f64::from(x);
                    assert!(
                        (actual / expected - 1.0).abs() < 0.001,
                        "JPEG {shape:?} {actual} {expected}"
                    );
                    assert_eq!(decode_png(&png).width as usize, shape.0);
                    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(jpeg));
                    decoder.decode().unwrap();
                    let info = decoder.info().unwrap();
                    assert_eq!((usize::from(info.width), usize::from(info.height)), shape);
                }
            }
        }
    }
}

/// Read the codec headers independently of the encoder's density calculation.
/// The default density is 1:1 when PNG has no pHYs chunk.
fn image_density(format: ImageFormat, bytes: &[u8]) -> ((u32, u32), (u32, u32)) {
    match format {
        ImageFormat::Png => {
            let reader = ::png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let info = reader.info();
            let density = info.pixel_dims.map_or((1, 1), |density| {
                assert_eq!(density.unit, ::png::Unit::Unspecified);
                (density.xppu, density.yppu)
            });
            ((info.width, info.height), density)
        }
        ImageFormat::Jpeg(_) => {
            assert_eq!(&bytes[6..11], b"JFIF\0");
            assert_eq!(bytes[13], 0);
            let density = (
                u32::from(u16::from_be_bytes(bytes[14..16].try_into().unwrap())),
                u32::from(u16::from_be_bytes(bytes[16..18].try_into().unwrap())),
            );
            let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
            decoder.read_info().unwrap();
            let info = decoder.info().unwrap();
            ((u32::from(info.width), u32::from(info.height)), density)
        }
        other => panic!("{other:?} has no pixel density"),
    }
}

fn decode_density_image(format: ImageFormat, bytes: &[u8]) -> Decoded {
    match format {
        ImageFormat::Png => decode_png(bytes),
        ImageFormat::Jpeg(_) => {
            let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
            let samples = decoder.decode().unwrap();
            let info = decoder.info().unwrap();
            assert_eq!(info.pixel_format, jpeg_decoder::PixelFormat::RGB24);
            Decoded {
                width: u32::from(info.width),
                height: u32::from(info.height),
                channels: 3,
                bits: 8,
                samples: samples.into_iter().map(u16::from).collect(),
            }
        }
        other => panic!("{other:?} has no pixel density"),
    }
}

fn assert_display_aspect(format: ImageFormat, bytes: &[u8], shape: (u32, u32), expected: f64) {
    let (actual_shape, (x, y)) = image_density(format, bytes);
    assert_eq!(actual_shape, shape);
    assert!((1..=u32::from(u16::MAX)).contains(&x));
    assert!((1..=u32::from(u16::MAX)).contains(&y));
    let actual = f64::from(shape.0) / f64::from(shape.1) * f64::from(y) / f64::from(x);
    assert!(
        (actual / expected - 1.0).abs() < 0.001,
        "{format:?} {shape:?}: display aspect {actual}, expected {expected}, density {x}:{y}"
    );
}

#[test]
fn reduced_square_and_near_square_sources_preserve_display_aspect_on_every_entry_point() {
    for (width, height) in [(6, 4), (18, 10), (18, 11)] {
        for pixel_format in [PixelFormat::Rgba, PixelFormat::Uyvy] {
            let mut frame = VideoFrame::builder()
                .resolution(width, height)
                .pixel_format(pixel_format)
                .data(any_frame_bytes(
                    pixel_format,
                    width as usize,
                    height as usize,
                    0x414,
                ))
                .build()
                .unwrap();
            let square = width as f32 / height as f32;
            for reduction in [
                Downscale::Off,
                Downscale::Half,
                Downscale::Quarter,
                Downscale::Eighth,
            ] {
                let factor = match reduction {
                    Downscale::Off => 1,
                    Downscale::Half => 2,
                    Downscale::Quarter => 4,
                    Downscale::Eighth => 8,
                };
                let shape = (width.div_ceil(factor), height.div_ceil(factor));
                for format in [ImageFormat::Png, ImageFormat::Jpeg(85)] {
                    let options = options(format).downscale(reduction);
                    // A source whose display aspect equals the output's shape
                    // needs square output pixels. Its decoded samples provide
                    // a reference unaffected by any density override.
                    frame.set_picture_aspect_ratio(
                        crate::PictureAspectRatio::new(shape.0 as f32 / shape.1 as f32).unwrap(),
                    );
                    let reference = frame.encode_image(&options).unwrap();
                    assert_eq!(image_density(format, &reference).1, (1, 1));
                    if format == ImageFormat::Png {
                        assert!(png_chunks(&reference)
                            .iter()
                            .all(|(kind, _)| kind != b"pHYs"));
                    }
                    let reference = decode_density_image(format, &reference);
                    for aspect in [
                        0.0,
                        square,
                        square * (1.0 + f32::EPSILON / 2.0),
                        square * (1.0 + 8.0 * f32::EPSILON),
                        4.0 / 3.0,
                        16.0 / 9.0,
                        2.0,
                    ] {
                        frame.set_picture_aspect_ratio(
                            crate::PictureAspectRatio::new(aspect).unwrap(),
                        );
                        let expected = if aspect == 0.0 {
                            f64::from(width) / f64::from(height)
                        } else {
                            f64::from(aspect)
                        };
                        let image = frame.encode_image(&options).unwrap();
                        assert_display_aspect(format, &image, shape, expected);
                        assert_eq!(decode_density_image(format, &image), reference);

                        let mut written = Vec::new();
                        frame.encode_image_to(&options, &mut written).unwrap();
                        assert_eq!(written, image);
                        let mut workspace = super::ImageWorkspace::new();
                        assert_eq!(workspace.encode(&frame, &options).unwrap(), image);
                        let retained = workspace.retained_bytes();
                        assert_eq!(workspace.encode(&frame, &options).unwrap(), image);
                        written.clear();
                        workspace.encode_to(&frame, &options, &mut written).unwrap();
                        assert_eq!(written, image);
                        assert_eq!(workspace.retained_bytes(), retained);
                    }
                }
            }
        }
    }
}

#[test]
fn small_valid_geometries_preserve_square_aspect_and_implicit_explicit_identity() {
    // Packed RGB, packed 4:2:2 and planar 4:2:0 cover odd heights and the
    // latter's even-height constraint without requiring a native runtime.
    for pixel_format in [PixelFormat::Bgra, PixelFormat::Uyvy, PixelFormat::I420] {
        for width in (2..=10u32).step_by(2) {
            for height in 1..=6u32 {
                if pixel_format == PixelFormat::I420 && height % 2 != 0 {
                    continue;
                }
                let base = VideoFrame::builder()
                    .resolution(width, height)
                    .pixel_format(pixel_format)
                    .data(any_frame_bytes(
                        pixel_format,
                        width as usize,
                        height as usize,
                        u64::from(width * 7 + height),
                    ))
                    .build()
                    .unwrap();
                let mut explicit = base.clone();
                explicit.set_picture_aspect_ratio(
                    crate::PictureAspectRatio::new(width as f32 / height as f32).unwrap(),
                );
                for (reduction, factor) in [
                    (Downscale::Off, 1),
                    (Downscale::Half, 2),
                    (Downscale::Quarter, 4),
                    (Downscale::Eighth, 8),
                ] {
                    let shape = (width.div_ceil(factor), height.div_ceil(factor));
                    for format in [ImageFormat::Png, ImageFormat::Jpeg(85)] {
                        let options = options(format).downscale(reduction);
                        let image = base.encode_image(&options).unwrap();
                        assert_eq!(image, explicit.encode_image(&options).unwrap());
                        assert_display_aspect(
                            format,
                            &image,
                            shape,
                            f64::from(width) / f64::from(height),
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn density_resolution_is_allocation_free_and_preserves_square_source_tolerance() {
    let mut frame = VideoFrame::builder().resolution(6, 4).build().unwrap();
    let source = Source::new(&frame);
    let (implicit, allocations) =
        crate::test_alloc::allocation_count(|| super::PixelDensity::for_source(&source, 2, 1));
    assert_eq!(allocations, 0);
    assert!(implicit.is_some());
    for aspect in [1.5, f32::from_bits(1.5f32.to_bits() + 1)] {
        frame.set_picture_aspect_ratio(crate::PictureAspectRatio::new(aspect).unwrap());
        assert_eq!(
            super::PixelDensity::for_source(&Source::new(&frame), 2, 1),
            implicit
        );
        assert_eq!(
            super::PixelDensity::for_source(&Source::new(&frame), 3, 2),
            None
        );
    }
    frame.set_picture_aspect_ratio(crate::PictureAspectRatio::new(1.500001).unwrap());
    assert!(super::PixelDensity::for_source(&Source::new(&frame), 3, 2).is_some());
    frame.set_picture_aspect_ratio(crate::PictureAspectRatio::new(2.0).unwrap());
    assert_eq!(
        super::PixelDensity::for_source(&Source::new(&frame), 2, 1),
        None
    );
}

#[test]
fn nearest_density_matches_a_full_denominator_scan() {
    let max = f64::from(u16::MAX);
    let low = (max - 2.0) / (max - 1.0);
    let high = (max - 1.0) / max;
    let midpoint = (low + high) / 2.0;
    let below = f64::from_bits(midpoint.to_bits() - 1);
    let above = f64::from_bits(midpoint.to_bits() + 1);
    for (aspect, expected) in [
        (below, (u16::MAX - 1, u16::MAX - 2)),
        (above, (u16::MAX, u16::MAX - 1)),
    ] {
        let density = super::PixelDensity::nearest(aspect);
        assert_eq!((density.x, density.y), expected);
    }
    let fixed = [
        f64::from(f32::MIN_POSITIVE),
        max.recip(),
        f64::from_bits(max.recip().to_bits() + 1),
        (max - 0.5).recip(),
        (max - 1.0).recip(),
        0.3,
        below,
        midpoint,
        above,
        1.0 - f64::EPSILON,
        1.0,
        1.0 + f64::EPSILON,
        std::f64::consts::PI,
        40_000.0,
        45_000.0,
        max - 0.500_001,
        max - 0.5,
        max - 0.499_999,
        max,
        f64::from(f32::MAX),
    ];
    let mut state = 0x531u32;
    let mut coordinate = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from((state >> 16).max(1))
    };
    let generated = (0..96).map(|i| {
        let numerator = coordinate() + [0.0, 0.499, 0.501][i % 3];
        let denominator = match i % 4 {
            0 => 1.0,
            1 => 2.0,
            _ => coordinate(),
        };
        if i % 2 == 0 {
            numerator / denominator
        } else {
            denominator / numerator
        }
    });
    for aspect in fixed.into_iter().chain(generated) {
        let density = super::PixelDensity::nearest(aspect);
        assert!(density.x > 0 && density.y > 0);
        let error = (f64::from(density.y) / f64::from(density.x) - aspect).abs();
        let best = (1..=u16::MAX).fold(f64::INFINITY, |best, x| {
            let x = f64::from(x);
            let y = (aspect * x).round().clamp(1.0, max);
            best.min((y / x - aspect).abs())
        });
        // The scan rounds its multiplication and division independently.
        assert!(
            error <= best + aspect * f64::EPSILON,
            "{aspect}: {density:?} has error {error}, scan found {best}"
        );
    }
}

#[test]
fn png_and_jpeg_write_reduced_density_pairs_without_changing_pixels() {
    let mut frame = VideoFrame::builder()
        .resolution(2, 2)
        .pixel_format(PixelFormat::Bgra)
        .data(any_frame_bytes(PixelFormat::Bgra, 2, 2, 0x531))
        .build()
        .unwrap();
    let max = u32::from(u16::MAX);
    for format in [ImageFormat::Png, ImageFormat::Jpeg(85)] {
        frame.set_picture_aspect_ratio(crate::PictureAspectRatio::SQUARE_PIXELS);
        let options = options(format);
        let reference = decode_density_image(format, &frame.encode_image(&options).unwrap());
        for (aspect, expected) in [
            (0.5, (2, 1)),
            (2.0, (1, 2)),
            (40_000.0, (1, 40_000)),
            (45_000.0, (1, 45_000)),
            (f32::MIN_POSITIVE, (max, 1)),
            (f32::MAX, (1, max)),
        ] {
            frame.set_picture_aspect_ratio(crate::PictureAspectRatio::new(aspect).unwrap());
            let encoded = frame.encode_image(&options).unwrap();
            assert_eq!(image_density(format, &encoded), ((2, 2), expected));
            assert_eq!(decode_density_image(format, &encoded), reference);
        }
    }
}

#[test]
fn square_pixel_sentinel_writes_exact_density_for_odd_reduced_shapes() {
    let frame = VideoFrame::builder().resolution(6, 10).build().unwrap();
    for format in [ImageFormat::Png, ImageFormat::Jpeg(85)] {
        let encoded = frame
            .encode_image(&options(format).downscale(Downscale::Quarter))
            .unwrap();
        // The 6:10 display aspect and 2:3 output shape require pixels at 9:10.
        assert_eq!(image_density(format, &encoded), ((2, 3), (10, 9)));
    }
}

#[test]
fn square_pixel_encodes_stay_identical_and_extreme_aspects_remain_positive() {
    for pixel_format in PixelFormat::ALL {
        let base = VideoFrame::builder()
            .resolution(18, 10)
            .pixel_format(pixel_format)
            .build()
            .unwrap();
        let mut explicit = base.clone();
        explicit.set_picture_aspect_ratio(crate::PictureAspectRatio::new(1.8).unwrap());
        for reduction in [
            Downscale::Off,
            Downscale::Half,
            Downscale::Quarter,
            Downscale::Eighth,
        ] {
            for options in every_output() {
                let options = options.downscale(reduction);
                assert_eq!(
                    base.encode_image(&options).unwrap(),
                    explicit.encode_image(&options).unwrap()
                );
            }
        }
    }
    for aspect in [f32::MIN_POSITIVE, f32::MAX] {
        let frame = VideoFrame::builder()
            .resolution(2, 2)
            .picture_aspect_ratio(crate::PictureAspectRatio::new(aspect).unwrap())
            .build()
            .unwrap();
        let source = Source::new(&frame);
        let density = super::PixelDensity::for_source(&source, 1, 1).unwrap();
        assert!(density.x > 0 && density.y > 0);
    }
}

#[test]
fn warm_workspace_allocates_output_once_without_retaining_it() {
    use crate::test_alloc::allocation_count;
    let frame = VideoFrame::builder()
        .resolution(64, 36)
        .pixel_format(PixelFormat::Bgra)
        .data(any_frame_bytes(PixelFormat::Bgra, 64, 36, 41))
        .build()
        .unwrap();
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg(85),
        ImageFormat::WebpLossless,
    ] {
        let options = options(format);
        let mut workspace = crate::image_encoding::ImageWorkspace::new();
        let expected = workspace.encode(&frame, &options).unwrap();
        let retained = workspace.retained_bytes();
        let mut reused = Vec::with_capacity(expected.len());
        let ((), codec_allocations) =
            allocation_count(|| workspace.encode_to(&frame, &options, &mut reused).unwrap());
        for _ in 0..3 {
            let (output, allocations) =
                allocation_count(|| workspace.encode(&frame, &options).unwrap());
            assert_eq!(output, expected);
            assert_eq!(output.capacity(), output.len());
            assert_eq!(
                allocations,
                codec_allocations + 1,
                "{format:?}: exactly one allocation beyond codec state"
            );
            assert_eq!(workspace.retained_bytes(), retained);
        }
        // Old output size cannot force a large allocation for a tiny next frame.
        let small = VideoFrame::builder().resolution(2, 2).build().unwrap();
        let small_output = workspace.encode(&small, &options).unwrap();
        assert_eq!(small_output, small.encode_image(&options).unwrap());
        assert!(small_output.capacity() <= 2 * 2 * 4 * 2 + 1024);
        workspace.release();
        assert!(workspace.output_hint.is_none());
        assert_eq!(workspace.retained_bytes(), 0);
    }
}

#[test]
fn reader_format_facts_match_the_frame_layout_for_every_format() {
    for format in PixelFormat::ALL {
        let frame = VideoFrame::builder()
            .resolution(4, 2)
            .pixel_format(format)
            .build()
            .unwrap();
        let info = format.info();
        let (expected_bits, expected_alpha) = if RGB_FORMATS.contains(&format) {
            (8, matches!(format, PixelFormat::Bgra | PixelFormat::Rgba))
        } else {
            let sampling = sampling(format);
            (sampling.bits, sampling.alpha)
        };
        assert_eq!(info.sample_width().bits(), expected_bits, "{format:?}");
        assert_eq!(info.has_alpha(), expected_alpha, "{format:?}");
        for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
            let source = Source::new(&frame);
            let plan = Plan::new(&source, &options(ImageFormat::Png).alpha(alpha)).unwrap();
            assert_eq!(
                plan.pixels::<u8>().reader.has_alpha(),
                alpha.keeps_alpha() && info.has_alpha(),
                "{format:?}"
            );
        }
    }
}

#[test]
fn direct_rows_require_contiguous_full_size_eight_bit_packed_rgb() {
    use crate::frames::RgbOrder;

    for format in PixelFormat::ALL {
        let order = match format {
            PixelFormat::Rgba | PixelFormat::Rgbx => Some(RgbOrder::Rgb),
            PixelFormat::Bgra | PixelFormat::Bgrx => Some(RgbOrder::Bgr),
            _ => None,
        };
        for padding in [0, 8] {
            let (width, height) = (18, 10);
            let stride = format.line_stride_bytes(width).unwrap() + padding;
            let data = vec![42; format.buffer_len(width, height, Some(stride)).unwrap()];
            let frame = BorrowedVideoFrame::builder(&data, width, height, format)
                .line_stride_bytes(stride)
                .build()
                .unwrap();
            let source = Source::new(&frame);
            for downscale in Downscale::ALL {
                for alpha in [AlphaMode::Keep, AlphaMode::Discard] {
                    let options = options(ImageFormat::Png).downscale(downscale).alpha(alpha);
                    let plan = Plan::new(&source, &options).unwrap();
                    let pixels = plan.pixels::<u8>();
                    let eligible = order.filter(|_| padding == 0 && downscale == Downscale::Off);
                    assert_eq!(
                        pixels.direct_rows(false),
                        eligible.map(|order| (data.as_slice(), order)),
                        "{format:?} {padding} {options:?}",
                    );
                    assert_eq!(
                        pixels.direct_rows(true),
                        eligible
                            .filter(|_| alpha.keeps_alpha() && format.info().has_alpha())
                            .map(|order| (data.as_slice(), order)),
                        "{format:?} {padding} {options:?}",
                    );
                    assert!(plan.pixels::<u16>().direct_rows(false).is_none());
                }
            }
        }
    }
}

#[test]
fn generic_video_sources_encode_and_workspaces_reuse_data_url_conversion() {
    fn encode<T: crate::VideoSource>(frame: &T, options: &ImageOptions) -> (Vec<u8>, String) {
        let image = frame.encode_image(options).unwrap();
        let mut output = Vec::new();
        frame.encode_image_to(options, &mut output).unwrap();
        assert_eq!(image, output);
        (image, frame.encode_image_data_url(options).unwrap())
    }
    let frame = VideoFrame::builder().resolution(4, 4).build().unwrap();
    let mut workspace = super::ImageWorkspace::new();
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg(85),
        ImageFormat::WebpLossless,
    ] {
        let options = ImageOptions::new(format);
        let (image, url) = encode(&frame, &options);
        assert_eq!(workspace.encode_data_url(&frame, &options).unwrap(), url);
        assert_eq!(workspace.encode(&frame, &options).unwrap(), image);
        let retained = workspace.retained_bytes();
        assert_eq!(workspace.encode_data_url(&frame, &options).unwrap(), url);
        assert_eq!(workspace.retained_bytes(), retained);
        let source: &dyn crate::VideoSource = &frame;
        assert_eq!(source.encode_image(&options).unwrap(), image);
        assert_eq!(source.encode_image_data_url(&options).unwrap(), url);
    }
}

#[test]
fn lossy_webp_encoder_storage_failure_keeps_its_documented_exception() {
    for sharp_yuv in [true, false] {
        let frame = VideoFrame::builder()
            .resolution(512, 512)
            .pixel_format(PixelFormat::Rgba)
            .data([64, 96, 128, 255].repeat(512 * 512))
            .build()
            .unwrap();
        let options = options(ImageFormat::WebpLossy(75)).webp_sharp_yuv(sharp_yuv);
        let error =
            crate::test_alloc::fail_allocations_at_least(200_000, || frame.encode_image(&options))
                .unwrap_err();
        assert!(
            matches!(
                error,
                Error::InvalidFrame(crate::FrameDefect::EncodingFailed {
                    codec: crate::ImageCodecKind::Webp,
                    ..
                })
            ),
            "SharpYUV={sharp_yuv}: {error:?}"
        );
    }
}

#[test]
fn lossy_webp_conversion_storage_failure_reports_image_scratch() {
    let frame = VideoFrame::builder()
        .resolution(512, 512)
        .pixel_format(PixelFormat::Bgra)
        .data([128, 96, 64, 255].repeat(512 * 512))
        .build()
        .unwrap();
    let error = crate::test_alloc::fail_allocations_at_least(200_000, || {
        frame.encode_image(&options(ImageFormat::WebpLossy(75)))
    })
    .unwrap_err();
    assert!(matches!(
        error,
        Error::AllocationFailed(crate::AllocationFailure {
            kind: crate::AllocationKind::ImageScratch,
            bytes: Some(1_048_576),
        })
    ));
}

#[test]
fn eight_bit_yuv_png_conversion_preserves_sixteen_bit_precision() {
    let frame = VideoFrame::builder()
        .resolution(2, 2)
        .pixel_format(PixelFormat::Uyvy)
        .data([128, 17, 128, 17].repeat(2))
        .build()
        .unwrap();
    for (depth, expected) in [(SampleDepth::Eight, 1), (SampleDepth::Sixteen, 299)] {
        let encoded = frame
            .encode_image(&options(ImageFormat::Png).depth(depth))
            .unwrap();
        let decoded = decode_png(&encoded);
        assert_eq!((decoded.width, decoded.height), (2, 2));
        for pixel in decoded.samples.chunks_exact(decoded.channels) {
            assert_eq!(&pixel[..3], &[expected; 3]);
        }
    }
}

#[test]
fn workspace_debug_summarizes_retained_conversion_storage() {
    fn summary(width: u32, height: u32) -> String {
        let frame = VideoFrame::builder()
            .resolution(width, height)
            .pixel_format(PixelFormat::Uyvy)
            .build()
            .unwrap();
        let mut workspace = crate::image_encoding::ImageWorkspace::new();
        let options = ImageOptions::new(ImageFormat::WebpLossy(75))
            .webp_effort(0)
            .webp_sharp_yuv(false);
        workspace.encode(&frame, &options).unwrap();
        assert!(workspace.retained_bytes() >= width as usize * height as usize * 4);
        format!("{workspace:?}")
    }
    crate::test_support::assert_bounded_debug(&[summary(4, 2)], &[summary(1920, 1080)]);
}

#[test]
fn every_image_format_states_its_capabilities_once() {
    use super::options::AlphaChannel;
    let mut frame = VideoFrame::builder()
        .resolution(4, 4)
        .pixel_format(PixelFormat::Rgba)
        .data([40, 80, 120, 90].repeat(16))
        .build()
        .unwrap();
    frame.set_picture_aspect_ratio(crate::PictureAspectRatio::new(2.0).unwrap());
    for format in ImageFormat::ALL {
        let info = format.info();
        let expected = match format {
            ImageFormat::Png => (
                crate::ImageCodecKind::Png,
                "image/png",
                AlphaChannel::Optional,
                true,
                true,
                true,
            ),
            ImageFormat::Jpeg(_) => (
                crate::ImageCodecKind::Jpeg,
                "image/jpeg",
                AlphaChannel::None,
                false,
                false,
                true,
            ),
            ImageFormat::WebpLossless => (
                crate::ImageCodecKind::Webp,
                "image/webp",
                AlphaChannel::Optional,
                false,
                false,
                false,
            ),
            ImageFormat::WebpLossy(_) => (
                crate::ImageCodecKind::Webp,
                "image/webp",
                AlphaChannel::AlwaysRgba,
                false,
                false,
                false,
            ),
        };
        assert_eq!(
            (
                info.codec,
                info.media_type,
                info.alpha,
                info.sixteen_bit,
                info.carries_color_tag,
                info.aspect_tag
            ),
            expected
        );
        for keep in [false, true] {
            let options = options(format).alpha(if keep {
                AlphaMode::Keep
            } else {
                AlphaMode::Discard
            });
            let source = Source::new(&frame);
            let plan = Plan::new(&source, &options).unwrap();
            let alpha = keep && info.alpha != AlphaChannel::None;
            assert_eq!(plan.alpha, alpha);
            assert_eq!(
                plan.channels().count(),
                if info.alpha == AlphaChannel::AlwaysRgba || alpha {
                    4
                } else {
                    3
                }
            );
            let image = frame.encode_image(&options).unwrap();
            let decoded = match format {
                ImageFormat::Png | ImageFormat::Jpeg(_) => decode_density_image(format, &image),
                ImageFormat::WebpLossless | ImageFormat::WebpLossy(_) => decode_webp(&image),
            };
            assert_eq!(
                decoded.channels,
                if alpha { 4 } else { 3 },
                "{format:?} {keep}"
            );
            match format {
                ImageFormat::Png => {
                    assert!(png_chunks(&image).iter().any(|(kind, _)| kind == b"pHYs"))
                }
                ImageFormat::Jpeg(_) => assert_ne!(image_density(format, &image).1, (1, 1)),
                ImageFormat::WebpLossless | ImageFormat::WebpLossy(_) => assert!(!info.aspect_tag),
            }
        }
        let source = Source::new(&frame);
        let sixteen = options(format).depth(SampleDepth::Sixteen);
        if info.sixteen_bit {
            assert_eq!(
                Plan::new(&source, &sixteen).unwrap().shape().depth,
                SampleDepth::Sixteen
            );
        } else {
            assert!(
                matches!(Plan::new(&source, &sixteen), Err(Error::InvalidInput(crate::InputDefect::SixteenBitNeedsPng { codec })) if codec == info.codec)
            );
        }
        let hdr = VideoFrame::builder()
            .resolution(4, 4)
            .metadata("<ndi_color_info transfer=\"bt_2100_pq\" primaries=\"bt_2100\"/>")
            .build()
            .unwrap();
        let source = Source::new(&hdr);
        assert!(matches!(
            Plan::new(&source, &options(format)),
            Err(Error::InvalidFrame(crate::FrameDefect::HdrRefused { .. }))
        ));
        let options = options(format).hdr(HdrPolicy::CodeValues);
        if info.carries_color_tag {
            let image = hdr.encode_image(&options).unwrap();
            assert!(png_chunks(&image).iter().any(|(kind, _)| kind == b"cICP"));
        } else {
            assert!(
                matches!(Plan::new(&source, &options), Err(Error::InvalidInput(crate::InputDefect::ColorTagNeedsPng { codec, .. })) if codec == info.codec)
            );
        }
    }
}

#[test]
fn buffered_shapes_check_each_webp_dimension_before_computing_storage() {
    for limit in [webp::MAX_LOSSLESS_DIMENSION, webp::MAX_LOSSY_DIMENSION] {
        let size = limit as u32;
        for channels in [super::Channels::Rgb, super::Channels::Rgba] {
            let shape = super::BufferedImageShape::new(limit, size, size, channels).unwrap();
            assert_eq!(shape.image_bytes, limit * limit * channels.count());
            assert_eq!(shape.rows.depth, SampleDepth::Eight);
            for (width, height, dimension) in [
                (size + 1, size, crate::ImageAxisKind::Width),
                (size, size + 1, crate::ImageAxisKind::Height),
            ] {
                assert!(
                    matches!(super::BufferedImageShape::new(limit, width, height, channels),
                    Err(Error::InvalidFrame(crate::FrameDefect::ImageDimension {
                        codec: crate::ImageCodecKind::Webp, dimension: actual, length, maximum
                    })) if actual == dimension && length == limit + 1 && maximum == limit)
                );
            }
        }
    }
}
