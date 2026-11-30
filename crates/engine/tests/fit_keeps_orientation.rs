//! Object > Fitting scales the picture's current transform in the frame's own inner space: the
//! picture's rotation and flips are kept, the frame's own rotation does not matter, Fill gives
//! the smallest uniform scale that covers the frame, and the Frame Fitting Options' crop amounts
//! are not applied by the menu commands.
use designcraft_doc::{Content, ItemId};
use designcraft_engine::{Session, cmd::base64_encode};
use designcraft_geom::{Affine, Point, Rect};
use serde_json::json;

/// A 600 × 300 pixel picture placed at 144 × 72 pt, its frame then cropped to 100 × 100 pt.
fn square_crop() -> (Session, ItemId) {
    let mut s = Session::new();
    s.execute("file.new", &json!({"width": 1000, "height": 1000, "facingPages": false})).unwrap();
    let png = designcraft_render::Rendered { width: 600, height: 300, pixels: vec![200; 600 * 300 * 4] }.to_png();
    let placed = s.execute("file.place", &json!({"base64": base64_encode(&png), "name": "photo.png", "x": 0, "y": 0, "width": 144})).unwrap();
    let id = ItemId(placed["id"].as_u64().unwrap());
    s.execute("transform.resize", &json!({"ids": [id.0], "from": [0, 0, 144, 72], "to": [0, 0, 100, 100]})).unwrap();
    (s, id)
}

fn edit(s: &mut Session, id: ItemId, f: impl Fn(&mut designcraft_doc::Item)) {
    s.edit(|d, _| {
        f(d.item_mut(id).unwrap());
        Ok(())
    })
    .unwrap();
}

fn graphic(s: &Session, id: ItemId) -> (Rect, designcraft_doc::Graphic) {
    let it = s.doc().unwrap().doc.item(id).unwrap();
    let Content::Graphic(g) = &it.content else { panic!("graphic fixture") };
    (it.inner_bounds(), g.clone())
}

/// The picture's bounding box in the frame's inner space, relative to the inner rect's origin.
fn shown(s: &Session, id: ItemId) -> [f64; 4] {
    let (r, g) = graphic(s, id);
    let b = g.xf.transform_rect_bbox(Rect::new(0.0, 0.0, g.size.0, g.size.1));
    [b.x0 - r.x0, b.y0 - r.y0, b.x1 - r.x0, b.y1 - r.y0]
}

fn close(a: [f64; 4], b: [f64; 4]) {
    assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6), "{a:?} != {b:?}");
}

fn fit(s: &mut Session, id: ItemId, mode: &str) {
    s.execute("object.fit", &json!({"ids": [id.0], "mode": mode})).unwrap();
}

fn det(xf: Affine) -> f64 {
    let c = xf.as_coeffs();
    c[0] * c[3] - c[1] * c[2]
}

#[test]
fn fill_covers_the_frame_at_the_smallest_scale_centred() {
    let (mut s, id) = square_crop();
    fit(&mut s, id, "fillProportionally");
    // 2:1 picture covering a 100 pt square: 200 × 100, centred.
    close(shown(&s, id), [-50.0, 0.0, 150.0, 100.0]);
    fit(&mut s, id, "fitProportionally");
    close(shown(&s, id), [0.0, 25.0, 100.0, 75.0]);
    fit(&mut s, id, "fitContentToFrame");
    close(shown(&s, id), [0.0, 0.0, 100.0, 100.0]);
}

#[test]
fn a_rotated_frame_fills_in_its_own_space() {
    let (mut s, id) = square_crop();
    // A turned frame carrying uneven crop amounts (as an imported one does): the menu's Fill
    // fits the frame's own inner rect, centred, whatever the turn and the crop.
    edit(&mut s, id, |it| {
        it.xf = Affine::translate((300.0, 300.0)) * Affine::rotate(0.5) * it.xf;
        if let Content::Graphic(g) = &mut it.content {
            g.crop = [12.0, -30.0, 4.0, 50.0];
        }
    });
    fit(&mut s, id, "fillProportionally");
    close(shown(&s, id), [-50.0, 0.0, 150.0, 100.0]);
}

#[test]
fn a_flipped_or_rotated_picture_keeps_its_flip_and_rotation() {
    for turn in [Affine::scale_non_uniform(1.0, -1.0), Affine::rotate(std::f64::consts::PI), Affine::rotate(std::f64::consts::FRAC_PI_2)] {
        let (mut s, id) = square_crop();
        edit(&mut s, id, |it| {
            if let Content::Graphic(g) = &mut it.content {
                g.xf = turn * g.xf;
            }
        });
        let before = graphic(&s, id).1.xf.as_coeffs();
        fit(&mut s, id, "fillProportionally");
        let after = graphic(&s, id).1.xf.as_coeffs();
        // Same orientation: the linear part only scaled (by a positive factor).
        let k = after[0].hypot(after[1]) / before[0].hypot(before[1]);
        for i in 0..4 {
            assert!((after[i] - before[i] * k).abs() < 1e-9, "{turn:?}: {before:?} -> {after:?}");
        }
        assert_eq!(det(Affine::new(after)).signum(), det(Affine::new(before)).signum());
        let b = shown(&s, id);
        // A quarter turn makes the picture 1:2 in the frame: 100 × 200, centred.
        let want = if (turn.as_coeffs()[0]).abs() < 0.5 { [0.0, -50.0, 100.0, 150.0] } else { [-50.0, 0.0, 150.0, 100.0] };
        close(b, want);
        fit(&mut s, id, "centerContent");
        close(shown(&s, id), want);
    }
}

#[test]
fn a_picture_already_filling_does_not_move_and_crop_amounts_are_not_applied() {
    let (mut s, id) = square_crop();
    fit(&mut s, id, "fillProportionally");
    let xf = graphic(&s, id).1.xf;
    // Crop amounts recorded in Frame Fitting Options (as an imported document carries them).
    edit(&mut s, id, |it| {
        if let Content::Graphic(g) = &mut it.content {
            g.crop = [-71.6, 168.9, 44.0, 107.5];
        }
    });
    fit(&mut s, id, "fillProportionally");
    let again = graphic(&s, id).1.xf.as_coeffs();
    assert!(xf.as_coeffs().iter().zip(again).all(|(a, b)| (a - b).abs() < 1e-9), "{xf:?} -> {again:?}");
}

#[test]
fn layout_frames_reads_a_frames_fill_and_where_its_picture_sits() {
    let (mut s, id) = square_crop();
    let entry = |s: &mut Session| s.execute("layout.frames", &json!({"ids": [id.0], "all": true})).unwrap()["frames"][0].clone();
    let e = entry(&mut s);
    assert_eq!(e["fill"], json!(null), "{e}");
    let p = &e["picture"];
    // The 144 × 72 picture in a 100 × 100 frame: 28 pt bare at the bottom.
    assert_eq!(
        (p["bounds"].clone(), p["frame"].clone(), p["bare"].clone(), p["covers"].clone()),
        (json!([0.0, 0.0, 144.0, 72.0]), json!([100.0, 100.0]), json!([0.0, 0.0, 28.0, 0.0]), json!(false)),
        "{e}"
    );
    assert!((p["coverScale"].as_f64().unwrap() - 100.0 / 72.0).abs() < 1e-5, "{e}");
    edit(&mut s, id, |it| {
        it.fill = designcraft_doc::Fill { tint: 0.5, ..designcraft_doc::Fill::swatch("[Paper]") };
    });
    fit(&mut s, id, "fillProportionally");
    let e = entry(&mut s);
    assert_eq!(e["fill"], json!({"swatch": "[Paper]", "tint": 50.0, "matchesBehind": true}), "{e}");
    let p = &e["picture"];
    assert_eq!(
        (p["bare"].clone(), p["covers"].clone(), p["coverScale"].clone(), p["pageBox"].clone()),
        (json!([0.0, 0.0, 0.0, 0.0]), json!(true), json!(1.0), e["box"].clone()),
        "{e}"
    );
}

/// The picture's bounding box set to `b` (frame inner space, from the inner rect's top-left),
/// keeping its orientation.
fn place_at(s: &mut Session, id: ItemId, b: [f64; 4]) {
    edit(s, id, |it| {
        let r = it.inner_bounds();
        if let Content::Graphic(g) = &mut it.content {
            let cur = g.xf.transform_rect_bbox(Rect::new(0.0, 0.0, g.size.0, g.size.1));
            let (sx, sy) = ((b[2] - b[0]) / cur.width(), (b[3] - b[1]) / cur.height());
            g.xf = Affine::translate((r.x0 + b[0] - cur.x0 * sx, r.y0 + b[1] - cur.y0 * sy)) * Affine::scale_non_uniform(sx, sy) * g.xf;
        }
    });
}

#[test]
fn cover_keeping_crop_scales_about_the_frame_centre_by_the_least_factor() {
    // Plain: the 144 × 72 picture at the top-left of a 100 pt square, 28 pt bare at the bottom.
    // Scaled by 100/72 about (50, 50): x -19.4..180.6, y -19.4..80.6, then 19.4 down.
    let (mut s, id) = square_crop();
    fit(&mut s, id, "coverKeepingCrop");
    let k = 100.0 / 72.0;
    let x0 = 50.0 - 50.0 * k;
    close(shown(&s, id), [x0, 0.0, x0 + 144.0 * k, 100.0]);

    // A rotated frame: the same, in the frame's own space.
    let (mut s, id) = square_crop();
    edit(&mut s, id, |it| it.xf = Affine::translate((300.0, 300.0)) * Affine::rotate(0.5) * it.xf);
    fit(&mut s, id, "coverKeepingCrop");
    close(shown(&s, id), [x0, 0.0, x0 + 144.0 * k, 100.0]);
}

#[test]
fn cover_keeping_crop_keeps_a_flipped_or_rotated_pictures_orientation() {
    for turn in [Affine::scale_non_uniform(1.0, -1.0), Affine::rotate(std::f64::consts::PI)] {
        let (mut s, id) = square_crop();
        edit(&mut s, id, |it| {
            if let Content::Graphic(g) = &mut it.content {
                g.xf = turn * g.xf;
            }
        });
        place_at(&mut s, id, [-10.0, 5.0, 134.0, 77.0]);
        let before = graphic(&s, id).1.xf.as_coeffs();
        fit(&mut s, id, "coverKeepingCrop");
        let after = graphic(&s, id).1.xf.as_coeffs();
        let k = after[0].hypot(after[1]) / before[0].hypot(before[1]);
        assert!((k - 100.0 / 72.0).abs() < 1e-9, "{turn:?}: {k}");
        for i in 0..4 {
            assert!((after[i] - before[i] * k).abs() < 1e-9, "{turn:?}: {before:?} -> {after:?}");
        }
        let b = shown(&s, id);
        assert!(b[0] <= 1e-9 && b[1] <= 1e-9 && b[2] >= 100.0 - 1e-9 && b[3] >= 100.0 - 1e-9, "{turn:?}: {b:?}");
    }
}

#[test]
fn cover_keeping_crop_leaves_a_covering_picture_as_it_is() {
    let (mut s, id) = square_crop();
    // Covers with room to spare, off-centre: nothing changes (no shrinking, no re-centring).
    place_at(&mut s, id, [-80.0, -30.0, 208.0, 114.0]);
    let xf = graphic(&s, id).1.xf;
    fit(&mut s, id, "coverKeepingCrop");
    let again = graphic(&s, id).1.xf.as_coeffs();
    assert!(xf.as_coeffs().iter().zip(again).all(|(a, b)| (a - b).abs() < 1e-9), "{xf:?} -> {again:?}");
}

#[test]
fn cover_keeping_crop_keeps_an_off_centre_crop_where_fill_would_re_centre_it() {
    // A designer's crop: the picture runs 60 pt past the frame's right side and 5 pt past its
    // left; it is 4 pt short at the top and 2 pt past the bottom: scaled to 100 pt high about the
    // frame's centre it is still 3 pt short at the top, which the least shift closes.
    let (mut s, id) = square_crop();
    place_at(&mut s, id, [-5.0, 4.0, 160.0, 102.0]);
    fit(&mut s, id, "coverKeepingCrop");
    let b = shown(&s, id);
    // Height 98 -> 100: k = 100/98 about (50, 50); x -6.1..162.2, y 3.06..103.06, then up 3.06.
    let k = 100.0 / 98.0;
    let want = [50.0 - 55.0 * k, 0.0, 50.0 + 110.0 * k, 100.0];
    close(b, want);
    // Fill puts the same picture's centre at the frame's centre instead.
    let (mut s, id) = square_crop();
    place_at(&mut s, id, [-5.0, 4.0, 160.0, 102.0]);
    fit(&mut s, id, "fillProportionally");
    let f = shown(&s, id);
    assert!(((f[0] + f[2]) / 2.0 - 50.0).abs() < 1e-9 && ((b[0] + b[2]) / 2.0 - 50.0).abs() > 20.0, "{f:?} {b:?}");
}

/// Turns the picture by `rad` about its own centre as it sits in the frame.
fn turn_picture(s: &mut Session, id: ItemId, rad: f64) {
    edit(s, id, |it| {
        if let Content::Graphic(g) = &mut it.content {
            let c = g.xf * Point::new(g.size.0 / 2.0, g.size.1 / 2.0);
            g.xf = Affine::translate((c.x, c.y)) * Affine::rotate(rad) * Affine::translate((-c.x, -c.y)) * g.xf;
        }
    });
}

/// The deepest bare gap below the frame's top edge over the columns the picture reaches, found by
/// walking down columns of the 100 pt square inner box in small steps (a brute-force check, independent of the engine's measure).
fn bare_top_by_scan(s: &Session, id: ItemId) -> f64 {
    let (r, g) = graphic(s, id);
    let inv = g.xf.inverse();
    let inside = |x: f64, y: f64| {
        let q = inv * Point::new(r.x0 + x, r.y0 + y);
        q.x >= -1e-6 && q.y >= -1e-6 && q.x <= g.size.0 + 1e-6 && q.y <= g.size.1 + 1e-6
    };
    let mut worst: f64 = 0.0;
    for i in 0..=400 {
        let x = 100.0 * f64::from(i) / 400.0;
        // A column the picture misses counts for the sides, not the top.
        if let Some(gap) = (0..=4000).map(|j| 100.0 * f64::from(j) / 4000.0).find(|y| inside(x, *y)) {
            worst = worst.max(gap);
        }
    }
    worst
}

fn picture(s: &mut Session, id: ItemId) -> serde_json::Value {
    s.execute("layout.frames", &json!({"ids": [id.0], "all": true})).unwrap()["frames"][0]["picture"].clone()
}

#[test]
fn a_thirty_degree_picture_after_fill_is_reported_bare_and_cover_keeping_crop_covers_it() {
    let (mut s, id) = square_crop();
    turn_picture(&mut s, id, 30f64.to_radians());
    // Fill scales the turned picture's bounding box (as InDesign does): the box covers the
    // frame, the picture's own shape leaves its corners bare, and layout.frames says so.
    fit(&mut s, id, "fillProportionally");
    let p = picture(&mut s, id);
    assert_eq!(p["covers"], json!(false), "{p}");
    let bare: Vec<f64> = p["bare"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(bare.iter().all(|v| *v > 1.0), "every side has a bare corner: {p}");
    let scan = bare_top_by_scan(&s, id);
    assert!((bare[0] - scan).abs() < 0.3, "bare top {} vs scan {scan} (columns 0.25 pt apart): {p}", bare[0]);
    assert!(p["coverScale"].as_f64().unwrap() > 1.0, "{p}");
    // The crop-keeping cover makes the picture's own shape cover the square, still turned 30°.
    fit(&mut s, id, "coverKeepingCrop");
    let p = picture(&mut s, id);
    assert_eq!((p["covers"].clone(), p["bare"].clone()), (json!(true), json!([0.0, 0.0, 0.0, 0.0])), "{p}");
    assert!((p["coverScale"].as_f64().unwrap() - 1.0).abs() < 1e-6, "just covers: {p}");
    assert!(bare_top_by_scan(&s, id) < 0.03);
    let c = graphic(&s, id).1.xf.as_coeffs();
    assert!((c[1].atan2(c[0]).to_degrees() - 30.0).abs() < 1e-6, "{c:?}");
}

#[test]
fn a_forty_five_degree_picture_after_fill_leaves_all_four_corners_bare() {
    let (mut s, id) = square_crop();
    turn_picture(&mut s, id, 45f64.to_radians());
    fit(&mut s, id, "fillProportionally");
    let p = picture(&mut s, id);
    assert_eq!(p["covers"], json!(false), "{p}");
    assert!(p["bare"].as_array().unwrap().iter().all(|v| v.as_f64().unwrap() > 1.0), "{p}");
    let scan = bare_top_by_scan(&s, id);
    assert!((p["bare"][0].as_f64().unwrap() - scan).abs() < 0.3, "scan {scan} (columns 0.25 pt apart): {p}");
    // Its bounding box does cover the frame: the old report (bounding boxes) said covers true.
    let b = shown(&s, id);
    assert!(b[0] <= 1e-9 && b[1] <= 1e-9 && b[2] >= 100.0 - 1e-9 && b[3] >= 100.0 - 1e-9, "{b:?}");
}

#[test]
fn an_ellipse_frame_is_covered_when_its_ellipse_is() {
    // The 2:1 picture turned 45° with its short side 100 pt, centred in the 100 pt square: it
    // covers the circle the square holds but not two of the square's corners.
    let place = |s: &mut Session, id: ItemId| {
        edit(s, id, |it| {
            let r = it.inner_bounds();
            if let Content::Graphic(g) = &mut it.content {
                g.xf = Affine::translate((r.x0 + 50.0, r.y0 + 50.0))
                    * Affine::rotate(45f64.to_radians())
                    * Affine::scale(100.0 / 300.0)
                    * Affine::translate((-300.0, -150.0));
            }
        });
    };
    let (mut s, id) = square_crop();
    place(&mut s, id);
    let p = picture(&mut s, id);
    assert_eq!(p["covers"], json!(false), "the square's corners are bare: {p}");
    let (mut s, id) = square_crop();
    edit(&mut s, id, |it| {
        it.path = designcraft_geom::shapes::ellipse(it.inner_bounds());
        it.shape = designcraft_doc::Shape::Oval;
    });
    place(&mut s, id);
    let p = picture(&mut s, id);
    assert_eq!((p["covers"].clone(), p["bare"].clone(), p["clipped"].clone()), (json!(true), json!([0.0, 0.0, 0.0, 0.0]), json!(false)), "{p}");
    assert!((p["coverScale"].as_f64().unwrap() - 1.0).abs() < 1e-3, "{p}");
}

/// The measure of a curved frame errs towards bare: after Cover Keeping Crop the true ellipse,
/// sampled densely from its equation, lies wholly on the picture (no tolerance beyond rounding).
#[test]
fn cover_keeping_crop_covers_the_true_ellipse_not_its_flattened_outline() {
    for (w, deg) in [(100.0, -3.5), (160.0, -3.5), (100.0, 30.0)] {
        let (mut s, id) = square_crop();
        s.execute("transform.resize", &json!({"ids": [id.0], "from": [0, 0, 100, 100], "to": [0, 0, w, 90.0]})).unwrap();
        edit(&mut s, id, |it| {
            it.path = designcraft_geom::shapes::ellipse(it.inner_bounds());
            it.shape = designcraft_doc::Shape::Oval;
        });
        turn_picture(&mut s, id, f64::to_radians(deg));
        fit(&mut s, id, "fillProportionally");
        fit(&mut s, id, "coverKeepingCrop");
        let (r, g) = graphic(&s, id);
        let inv = g.xf.inverse();
        let (c, a, b) = (r.center(), r.width() / 2.0, r.height() / 2.0);
        let worst = (0..20000)
            .map(|i| {
                let t = std::f64::consts::TAU * f64::from(i) / 20000.0;
                let q = inv * Point::new(c.x + a * t.cos(), c.y + b * t.sin());
                (-q.x).max(-q.y).max(q.x - g.size.0).max(q.y - g.size.1)
            })
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(worst <= 1e-9, "{w} wide at {deg}°: the true ellipse leaves the picture by {worst} px");
        assert_eq!(picture(&mut s, id)["covers"], json!(true));
    }
}

#[test]
fn fit_content_to_frame_shears_a_turned_picture_to_the_frame() {
    // Fit Content to Frame scales the turned picture's bounding box to the frame's width and
    // height apart, as on the bounding box: the turned picture is sheared (documented).
    let (mut s, id) = square_crop();
    turn_picture(&mut s, id, 30f64.to_radians());
    fit(&mut s, id, "fitContentToFrame");
    close(shown(&s, id), [0.0, 0.0, 100.0, 100.0]);
    let c = graphic(&s, id).1.xf.as_coeffs();
    let dot = c[0] * c[2] + c[1] * c[3];
    assert!(dot.abs() > 1e-6, "the picture's axes are no longer square: {c:?}");
}

#[test]
fn a_picture_scaled_to_nothing_is_fitted_from_its_natural_size() {
    let (mut s, id) = square_crop();
    edit(&mut s, id, |it| {
        if let Content::Graphic(g) = &mut it.content {
            g.xf = Affine::scale(0.0);
        }
    });
    fit(&mut s, id, "fillProportionally");
    close(shown(&s, id), [-50.0, 0.0, 150.0, 100.0]);
}

/// A flipped picture in a frame whose Frame Fitting Options are set: the options' fitting keeps
/// the flip, and auto-fit on a resize keeps it too.
#[test]
fn frame_fitting_options_and_auto_fit_keep_a_flipped_pictures_flip() {
    let (mut s, id) = square_crop();
    edit(&mut s, id, |it| {
        if let Content::Graphic(g) = &mut it.content {
            g.xf = Affine::scale_non_uniform(-1.0, 1.0) * g.xf;
        }
    });
    assert!(det(graphic(&s, id).1.xf) < 0.0);
    s.execute("object.fittingOptions", &json!({"ids": [id.0], "fitting": "fillProportionally", "crop": 10})).unwrap();
    let g = graphic(&s, id).1;
    assert!(det(g.xf) < 0.0, "the flip is kept: {:?}", g.xf);
    // The crop amounts widen the area: 120 pt high, 240 wide, centred.
    close(shown(&s, id), [-70.0, -10.0, 170.0, 110.0]);
    s.execute("object.fittingOptions", &json!({"ids": [id.0], "autoFit": true, "fitting": "fillProportionally", "crop": 0})).unwrap();
    let box_ = s.execute("layout.frames", &json!({"ids": [id.0], "all": true})).unwrap()["frames"][0]["box"].clone();
    let b: Vec<f64> = box_.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    s.execute("transform.resize", &json!({"ids": [id.0], "from": b, "to": [b[0], b[1], b[0] + 300.0, b[3]]})).unwrap();
    let g = graphic(&s, id).1;
    assert!(det(g.xf) < 0.0, "auto-fit keeps the flip: {:?}", g.xf);
    // 300 × 100 frame, 2:1 picture: 300 × 150, centred.
    close(shown(&s, id), [0.0, -25.0, 300.0, 125.0]);
    assert_eq!(picture(&mut s, id)["covers"], json!(true));
}

/// With the picture selected (Direct Selection), Flip, Rotate and Shear act on the picture
/// inside its frame about the picture's own reference point; the frame stays as it is.
#[test]
fn flip_rotate_and_shear_with_the_content_selected_turn_the_picture_not_the_frame() {
    for (cmd, params) in
        [("transform.flip", json!({"axis": "horizontal"})), ("transform.rotate", json!({"angle": 30})), ("transform.shear", json!({"angle": 20}))]
    {
        let (mut s, id) = square_crop();
        let frame = s.doc().unwrap().doc.item(id).unwrap().xf;
        let (r, g0) = graphic(&s, id);
        let centre = g0.xf * Point::new(g0.size.0 / 2.0, g0.size.1 / 2.0);
        s.execute("selection.set", &json!({"ids": [id.0], "content": true})).unwrap();
        s.execute(cmd, &params).unwrap();
        let it = s.doc().unwrap().doc.item(id).unwrap().clone();
        assert_eq!(it.xf, frame, "{cmd}: the frame is not transformed");
        assert_eq!(it.inner_bounds(), r, "{cmd}: the frame's path is not changed");
        let g = graphic(&s, id).1;
        assert_ne!(g.xf, g0.xf, "{cmd}: the picture is transformed");
        let c = g.xf * Point::new(g.size.0 / 2.0, g.size.1 / 2.0);
        assert!((c - centre).hypot() < 1e-9, "{cmd}: about the picture's centre: {c:?} vs {centre:?}");
        if cmd == "transform.flip" {
            assert!(det(g.xf) < 0.0, "the picture is flipped");
        }
    }
    // Named ids still mean the frames.
    let (mut s, id) = square_crop();
    let frame = s.doc().unwrap().doc.item(id).unwrap().xf;
    s.execute("transform.flip", &json!({"axis": "horizontal", "ids": [id.0]})).unwrap();
    assert_ne!(s.doc().unwrap().doc.item(id).unwrap().xf, frame);
}
