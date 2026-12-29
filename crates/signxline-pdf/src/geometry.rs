use hayro_syntax::page::{Page, Rotation};

use crate::PdfError;

/// A position in the displayed page: the visible box with its rotation
/// applied, the origin at the top left, y down, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A rectangle in the displayed page. `x` and `y` are its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The size of a page as it is displayed, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    /// Starts at 1.
    pub number: u32,
    pub width: f64,
    pub height: f64,
    /// 0, 90, 180 or 270 degrees clockwise. The width and height already
    /// include it.
    pub rotation: u16,
}

/// Maps between the user space of a page and the displayed page. All positions
/// go through it, so there is one mapping.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    /// The visible box in user space.
    llx: f64,
    lly: f64,
    urx: f64,
    ury: f64,
    /// The displayed size.
    width: f64,
    height: f64,
    rotation: Rotation,
}

impl Frame {
    /// Uses the box that hayro renders. A box without area becomes A4, and
    /// sides are at least 1 point. Both keep the lower left corner of the crop
    /// box that was cut to the media box.
    ///
    /// Numbers too large for hayro's `f32` become infinite. Such a page has no
    /// usable frame, so the file is `Malformed`.
    pub(crate) fn new(page: &Page<'_>) -> Result<Frame, PdfError> {
        let visible = page.intersected_crop_box();
        let (w, h) = page.base_dimensions();
        let (llx, lly, w, h) = (visible.x0, visible.y0, f64::from(w), f64::from(h));
        if ![llx, lly, w, h].iter().all(|value| value.is_finite()) {
            return Err(PdfError::Malformed);
        }
        let rotation = page.rotation();
        let (width, height) = match rotation {
            Rotation::None | Rotation::Flipped => (w, h),
            Rotation::Horizontal | Rotation::FlippedHorizontal => (h, w),
        };
        Ok(Frame {
            llx,
            lly,
            urx: llx + w,
            ury: lly + h,
            width,
            height,
            rotation,
        })
    }

    pub(crate) fn page_info(self, number: u32) -> PageInfo {
        PageInfo {
            number,
            width: self.width,
            height: self.height,
            rotation: match self.rotation {
                Rotation::None => 0,
                Rotation::Horizontal => 90,
                Rotation::Flipped => 180,
                Rotation::FlippedHorizontal => 270,
            },
        }
    }
}

impl Frame {
    /// Maps a point in user space to the displayed page.
    pub(crate) fn to_displayed(self, user: Point) -> Point {
        let Point { x: px, y: py } = user;
        let (x, y) = match self.rotation {
            Rotation::None => (px - self.llx, self.ury - py),
            Rotation::Horizontal => (py - self.lly, px - self.llx),
            Rotation::Flipped => (self.urx - px, py - self.lly),
            Rotation::FlippedHorizontal => (self.ury - py, self.urx - px),
        };
        Point { x, y }
    }

    /// Maps a point in the displayed page to user space.
    pub(crate) fn to_user(self, displayed: Point) -> Point {
        let Point { x, y } = displayed;
        let (px, py) = match self.rotation {
            Rotation::None => (self.llx + x, self.ury - y),
            Rotation::Horizontal => (self.llx + y, self.lly + x),
            Rotation::Flipped => (self.urx - x, self.lly + y),
            Rotation::FlippedHorizontal => (self.urx - y, self.ury - x),
        };
        Point { x: px, y: py }
    }

    /// Maps the rectangle between two opposite corners in user space, given in
    /// any order, to the displayed page.
    pub(crate) fn rect_to_displayed(self, corner: Point, opposite: Point) -> Rect {
        let a = self.to_displayed(corner);
        let b = self.to_displayed(opposite);
        Rect {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            width: (a.x - b.x).abs(),
            height: (a.y - b.y).abs(),
        }
    }
}

#[cfg(test)]
mod tests {
    use hayro_syntax::Pdf;

    use super::*;
    use crate::common;

    const MEDIA_BOX: [f64; 4] = [0.0, 0.0, 700.0, 900.0];
    const CROP_BOX: [f64; 4] = [50.0, 60.0, 662.0, 852.0];

    const USER_POINTS: [Point; 5] = [
        point(150.0, 700.0),
        point(50.0, 60.0),
        point(662.0, 852.0),
        point(0.0, 0.0),
        point(400.5, 123.25),
    ];

    const fn point(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    fn pdf(crop_box: [f64; 4], rotate: i64) -> Pdf {
        let page = common::Page {
            media_box: MEDIA_BOX,
            crop_box: Some(crop_box),
            rotate: Some(rotate),
            ..Default::default()
        };
        Pdf::new(common::save_classic(common::document(&[page]))).expect("the file must open")
    }

    fn offset_frame(rotate: i64) -> Frame {
        Frame::new(&pdf(CROP_BOX, rotate).pages()[0]).expect("a frame")
    }

    #[track_caller]
    fn assert_close(actual: Point, expected: Point) {
        let (dx, dy) = (actual.x - expected.x, actual.y - expected.y);
        assert!(
            dx.abs() < 0.001 && dy.abs() < 0.001,
            "{actual:?} is not {expected:?}"
        );
    }

    #[test]
    fn offset_page_maps_in_all_rotations() {
        let table = [
            (0, (612.0, 792.0), point(100.0, 152.0)),
            (90, (792.0, 612.0), point(640.0, 100.0)),
            (180, (612.0, 792.0), point(512.0, 640.0)),
            (270, (792.0, 612.0), point(152.0, 512.0)),
        ];
        for (rotate, (width, height), origin) in table {
            let frame = offset_frame(rotate);
            let info = frame.page_info(1);
            assert_eq!(i64::from(info.rotation), rotate);
            assert_close(point(info.width, info.height), point(width, height));
            assert_close(frame.to_displayed(point(150.0, 700.0)), origin);
            assert_close(frame.to_user(origin), point(150.0, 700.0));
        }
    }

    /// The pages in the browser place fields with the same vectors.
    #[test]
    fn shared_vectors() {
        let text = include_str!("../../../apps/page-layout/vectors.json");
        let all: Vec<serde_json::Value> = serde_json::from_str(text).expect("vectors");
        assert_eq!(all.len(), 4);
        for v in all {
            let n = |value: &serde_json::Value| value.as_f64().expect("a number");
            let crop = [0, 1, 2, 3].map(|i| n(&v["crop"][i]));
            let rotate = v["rotate"].as_i64().expect("a rotation");
            let frame = Frame::new(&pdf(crop, rotate).pages()[0]).expect("a frame");
            let info = frame.page_info(1);
            assert_close(
                point(info.width, info.height),
                point(n(&v["width"]), n(&v["height"])),
            );
            let corner = point(n(&v["box"]["x"]), n(&v["box"]["y"]));
            let printed = point(n(&v["printed"][0]), n(&v["printed"][1]));
            assert_close(frame.to_user(corner), printed);
        }
    }

    #[test]
    fn to_user_inverts_to_displayed() {
        for rotate in [0, 90, 180, 270] {
            let frame = offset_frame(rotate);
            for user in USER_POINTS {
                assert_close(frame.to_user(frame.to_displayed(user)), user);
            }
        }
    }

    #[test]
    fn frame_agrees_with_hayro() {
        let boxes = [
            CROP_BOX,
            // No area, so A4.
            [50.0, 60.0, 50.0, 852.0],
            // Narrower than 1 point.
            [50.0, 60.0, 50.5, 852.0],
            // Outside the media box.
            [800.0, 60.0, 900.0, 852.0],
        ];
        for crop_box in boxes {
            for rotate in [0, 90, 180, 270] {
                let pdf = pdf(crop_box, rotate);
                let page = &pdf.pages()[0];
                let frame = Frame::new(page).expect("a frame");

                let (width, height) = page.render_dimensions();
                let info = frame.page_info(1);
                assert_close(
                    point(info.width, info.height),
                    point(width.into(), height.into()),
                );

                let [a, b, c, d, e, f] = page.initial_transform(true).as_coeffs();
                for user in USER_POINTS {
                    let x = a * user.x + c * user.y + e;
                    let y = b * user.x + d * user.y + f;
                    assert_close(frame.to_displayed(user), point(x, y));
                }
            }
        }
    }

    #[test]
    fn rect_corners_can_be_in_any_order() {
        let table = [
            (0, point(100.0, 132.0), point(100.0, 20.0)),
            (90, point(640.0, 100.0), point(20.0, 100.0)),
            (180, point(412.0, 640.0), point(100.0, 20.0)),
            (270, point(132.0, 412.0), point(20.0, 100.0)),
        ];
        let corners = [
            (point(150.0, 700.0), point(250.0, 720.0)),
            (point(250.0, 720.0), point(150.0, 700.0)),
            (point(150.0, 720.0), point(250.0, 700.0)),
            (point(250.0, 700.0), point(150.0, 720.0)),
        ];
        for (rotate, origin, size) in table {
            let frame = offset_frame(rotate);
            for (corner, opposite) in corners {
                let rect = frame.rect_to_displayed(corner, opposite);
                assert_close(point(rect.x, rect.y), origin);
                assert_close(point(rect.width, rect.height), size);
            }
        }
    }
}
