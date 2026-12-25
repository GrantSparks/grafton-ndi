use super::*;

/// Independent SDK geometry expectations, recorded against the old cached
/// layout fields before making the plane table the only stored geometry.
#[test]
fn video_layout_quantities_match_sdk_geometry_for_every_format() {
    for format in PixelFormat::ALL {
        let bytes = match format {
            PixelFormat::Bgra | PixelFormat::Bgrx | PixelFormat::Rgba | PixelFormat::Rgbx => 4,
            PixelFormat::Uyvy
            | PixelFormat::Uyva
            | PixelFormat::P216
            | PixelFormat::Pa16
            | PixelFormat::Na4g
            | PixelFormat::Nb4g => 2,
            _ => 1,
        };
        for width in [2u32, 642] {
            for height in [1u32, 2, 4] {
                for padding in [0usize, 1, 2, 64] {
                    let active = width as usize * bytes;
                    let stride = active + padding;
                    let rows = height as usize;
                    let geometries = match format {
                        PixelFormat::Yv12 | PixelFormat::I420 => {
                            if !height.is_multiple_of(2) || !stride.is_multiple_of(2) {
                                assert!(ValidatedVideoLayout::new_uncompressed(
                                    format,
                                    width,
                                    height,
                                    Some(stride)
                                )
                                .is_err());
                                continue;
                            }
                            vec![
                                (stride, active, rows),
                                (stride / 2, active / 2, rows / 2),
                                (stride / 2, active / 2, rows / 2),
                            ]
                        }
                        PixelFormat::Nv12 => {
                            if !height.is_multiple_of(2) {
                                assert!(ValidatedVideoLayout::new_uncompressed(
                                    format,
                                    width,
                                    height,
                                    Some(stride)
                                )
                                .is_err());
                                continue;
                            }
                            vec![(stride, active, rows), (stride, active, rows / 2)]
                        }
                        PixelFormat::Uyva => {
                            if !stride.is_multiple_of(2) {
                                assert!(ValidatedVideoLayout::new_uncompressed(
                                    format,
                                    width,
                                    height,
                                    Some(stride)
                                )
                                .is_err());
                                continue;
                            }
                            vec![(stride, active, rows), (stride / 2, active / 2, rows)]
                        }
                        PixelFormat::P216 => vec![(stride, active, rows); 2],
                        PixelFormat::Pa16 | PixelFormat::Na48 | PixelFormat::Na4g => {
                            vec![(stride, active, rows); 3]
                        }
                        PixelFormat::Nb48 | PixelFormat::Nb4g => vec![(stride, active, rows); 4],
                        _ => vec![(stride, active, rows)],
                    };
                    let storage = geometries
                        .iter()
                        .map(|(stride, _, rows)| stride * rows)
                        .sum();
                    let payload = geometries
                        .iter()
                        .map(|(_, active, rows)| active * rows)
                        .sum();
                    let &(last_stride, last_active, _) = geometries.last().unwrap();
                    let layout =
                        ValidatedVideoLayout::new_uncompressed(format, width, height, Some(stride))
                            .unwrap();
                    let quantities = |layout: ValidatedVideoLayout| {
                        (
                            layout.sdk_line_stride(),
                            layout.data_len_bytes(),
                            layout.payload_len_bytes(),
                            layout.planes().len(),
                            layout.trailing_padding(),
                        )
                    };
                    assert_eq!(
                        quantities(layout),
                        (
                            stride as i32,
                            storage,
                            payload,
                            geometries.len(),
                            last_stride - last_active
                        ),
                        "{format:?}, {width}x{height}, padding={padding}"
                    );
                    assert_eq!(
                        quantities(*layout.packed().as_layout()),
                        (active as i32, payload, payload, geometries.len(), 0),
                        "packed {format:?}, {width}x{height}, padding={padding}"
                    );
                }
            }
        }
    }
}

#[test]
fn video_layout_stores_no_derived_geometry() {
    // The old layout occupied 176/92 bytes: removing its four usize caches
    // leaves only the three source values and the four-plane table.
    let expected = if size_of::<usize>() == 8 { 144 } else { 76 };
    assert_eq!(size_of::<ValidatedVideoLayout>(), expected);
}

#[cfg(feature = "image-encoding")]
#[test]
fn plane_roles_name_the_documented_planes_for_every_format() {
    for format in PixelFormat::ALL {
        for padding in [0, 2, 64] {
            let stride = 4 * usize::from(format.info().bytes_per_pixel()) + padding;
            let layout =
                ValidatedVideoLayout::new_uncompressed(format, 4, 4, Some(stride)).unwrap();
            let data: Vec<_> = (0..layout.data_len_bytes()).map(|i| i as u8).collect();
            // SAFETY: the initialized buffer covers this layout for both borrows.
            let roles = unsafe { layout.plane_roles(data.as_ptr()) };
            let planes: Vec<_> = unsafe { layout.view_planes(data.as_ptr()) }.collect();
            let equal = |role: VideoPlane<'_>, index: usize| {
                let expected = planes[index];
                assert_eq!(
                    role.row_stride_bytes(),
                    expected.row_stride_bytes(),
                    "{format:?}"
                );
                assert_eq!(
                    role.active_row_bytes(),
                    expected.active_row_bytes(),
                    "{format:?}"
                );
                assert_eq!(role.row_count(), expected.row_count(), "{format:?}");
                for (actual, expected) in role.rows().zip(expected.rows()) {
                    assert_eq!(actual.as_ptr(), expected.as_ptr(), "{format:?}");
                    assert_eq!(actual, expected, "{format:?}");
                }
            };
            match roles {
                PlaneRoles::PackedRgb { pixels, order } => {
                    assert!(matches!(
                        (format, order),
                        (PixelFormat::Rgba | PixelFormat::Rgbx, RgbOrder::Rgb)
                            | (PixelFormat::Bgra | PixelFormat::Bgrx, RgbOrder::Bgr)
                    ));
                    equal(pixels, 0);
                }
                PlaneRoles::Packed422 { pixels } => {
                    assert_eq!(format, PixelFormat::Uyvy);
                    equal(pixels, 0);
                }
                PlaneRoles::PackedAlpha { pixels, alpha } => {
                    assert_eq!(format, PixelFormat::Uyva);
                    equal(pixels, 0);
                    equal(alpha, 1);
                }
                PlaneRoles::SemiPlanar420 { luma, chroma } => {
                    assert_eq!(format, PixelFormat::Nv12);
                    equal(luma, 0);
                    equal(chroma, 1);
                }
                PlaneRoles::Planar420 { luma, cb, cr } => {
                    assert!(matches!(format, PixelFormat::Yv12 | PixelFormat::I420));
                    equal(luma, 0);
                    if format == PixelFormat::Yv12 {
                        equal(cr, 1);
                        equal(cb, 2);
                    } else {
                        equal(cb, 1);
                        equal(cr, 2);
                    }
                }
                PlaneRoles::SemiPlanar422 {
                    luma,
                    chroma,
                    alpha,
                } => {
                    assert!(matches!(format, PixelFormat::P216 | PixelFormat::Pa16));
                    assert_eq!(alpha.is_some(), format == PixelFormat::Pa16);
                    equal(luma, 0);
                    equal(chroma, 1);
                    if let Some(alpha) = alpha {
                        equal(alpha, 2);
                    }
                }
                PlaneRoles::Planar444 {
                    luma,
                    cb,
                    cr,
                    alpha,
                } => {
                    assert!(matches!(
                        format,
                        PixelFormat::Na48
                            | PixelFormat::Nb48
                            | PixelFormat::Na4g
                            | PixelFormat::Nb4g
                    ));
                    assert_eq!(
                        alpha.is_some(),
                        matches!(format, PixelFormat::Nb48 | PixelFormat::Nb4g)
                    );
                    equal(luma, 0);
                    equal(cb, 1);
                    equal(cr, 2);
                    if let Some(alpha) = alpha {
                        equal(alpha, 3);
                    }
                }
            }
        }
    }
}

#[test]
fn plane_packings_describe_active_borrowed_and_owned_rows() {
    use PixelFormat as F;
    use PlanePacking as P;

    let cases: &[(PixelFormat, u32, bool, &[PlanePacking])] = &[
        (F::Uyvy, 8, false, &[P::Uyvy]),
        (F::Uyva, 8, true, &[P::Uyvy, P::Alpha]),
        (F::P216, 16, false, &[P::Luma, P::CbCr]),
        (F::Pa16, 16, true, &[P::Luma, P::CbCr, P::Alpha]),
        (F::Yv12, 8, false, &[P::Luma, P::Cr, P::Cb]),
        (F::I420, 8, false, &[P::Luma, P::Cb, P::Cr]),
        (F::Nv12, 8, false, &[P::Luma, P::CbCr]),
        (F::Bgra, 8, true, &[P::Bgra]),
        (F::Bgrx, 8, false, &[P::Bgrx]),
        (F::Rgba, 8, true, &[P::Rgba]),
        (F::Rgbx, 8, false, &[P::Rgbx]),
        (F::Na48, 8, false, &[P::Luma, P::Cb, P::Cr]),
        (F::Nb48, 8, true, &[P::Luma, P::Cb, P::Cr, P::Alpha]),
        (F::Na4g, 16, false, &[P::Luma, P::Cb, P::Cr]),
        (F::Nb4g, 16, true, &[P::Luma, P::Cb, P::Cr, P::Alpha]),
    ];
    assert!(cases.iter().map(|case| case.0).eq(PixelFormat::ALL));
    for &(format, bits, alpha, packings) in cases {
        let info = format.info();
        assert_eq!(info.has_alpha(), alpha, "{format:?}");
        assert_eq!(info.sample_bits(), bits);
        assert_eq!(info.plane_count(), packings.len());
        assert_eq!(info.plane_packings(), packings);

        // Each row, including chroma, has a gap. Initialize send room too so
        // the comparison catches any padding or tail leaking into the copy.
        let stride = format.line_stride_bytes(4).unwrap() + 4;
        let allocation = format
            .send_buffer_len(4, 4, Some(stride), ScanType::Progressive)
            .unwrap();
        let storage: Vec<_> = (0..allocation).map(|i| i as u8).collect();
        let borrowed = BorrowedVideoFrame::builder(&storage, 4, 4, format)
            .line_stride_bytes(stride)
            .allow_send_from_padding_and_tail(true)
            .build()
            .unwrap();
        let owned = borrowed.to_owned();
        assert_eq!(borrowed.planes().len(), packings.len());
        assert_eq!(owned.planes().len(), packings.len());
        let mut offset = 0;
        let mut payload = 0;
        for (i, (&packing, (input, output))) in packings
            .iter()
            .zip(borrowed.planes().zip(owned.planes()))
            .enumerate()
        {
            let (groups, samples) = match packing {
                P::Bgra | P::Bgrx | P::Rgba | P::Rgbx => (4, 4),
                P::Uyvy => (2, 4),
                P::CbCr => (2, 2),
                P::Cb | P::Cr if matches!(format, F::I420 | F::Yv12) => (2, 1),
                P::Luma | P::Cb | P::Cr | P::Alpha => (4, 1),
            };
            let rows = if i > 0 && matches!(format, F::Yv12 | F::I420 | F::Nv12) {
                2
            } else {
                4
            };
            let active = groups * samples * (bits as usize / 8);
            let step = if i > 0 && matches!(format, F::I420 | F::Yv12 | F::Uyva) {
                stride / 2
            } else {
                stride
            };
            assert_eq!(packing.samples_per_group(), samples);
            for plane in [
                input,
                output,
                borrowed.plane(i).unwrap(),
                owned.plane(i).unwrap(),
            ] {
                assert_eq!(plane.packing(), packing, "{format:?} #{i}");
                assert_eq!(plane.sample_bits(), bits);
                assert_eq!(plane.groups_per_row(), groups);
                assert_eq!(plane.active_row_bytes(), active);
                assert_eq!(plane.row_count(), rows);
                assert!(plane.row(rows).is_none());
                assert!(plane.row(usize::MAX).is_none());
            }
            assert_eq!(input.row_stride_bytes(), step);
            assert_eq!(output.row_stride_bytes(), active);
            assert!(input.data().is_none());
            for (index, (src, dst)) in input.rows().zip(output.rows()).enumerate() {
                let start = offset + index * step;
                assert_eq!(src, &storage[start..start + active]);
                assert_eq!(src, dst);
            }
            let end = payload + rows * active;
            assert_eq!(output.data().unwrap(), &owned.data()[payload..end]);
            offset += rows * step;
            payload = end;
        }
        assert_eq!(offset, format.buffer_len(4, 4, Some(stride)).unwrap());
        assert_eq!(payload, owned.data().len());
        for index in [packings.len(), usize::MAX] {
            assert!(borrowed.plane(index).is_none());
            assert!(owned.plane(index).is_none());
        }
        for (width, height, stride) in [
            (0, 2, None),
            (2, 0, None),
            (3, 2, None),
            (u32::MAX - 1, u32::MAX, None),
            (4, 4, Some(usize::MAX - 1)),
        ] {
            assert!(format.buffer_len(width, height, stride).is_err());
        }
    }
}
