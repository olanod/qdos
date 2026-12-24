//! `s4.image`: a picture, whole, in the middle of its box. One side that the app gives, or a parent
//! that stretches it, gives the other by the picture's shape; with neither it is as wide as the
//! picture has pixels. It keeps its size beside a long text, but is no wider than its parent, and then
//! less high too. Its padding is dropped. Its corners are round as a plate's, and on a plate as a row's. Its alt is in its
//! place until the picture is there, on a plain surface, if all of it has room; an image that names no
//! picture is its alt, a text.

use s4_protocol::{CrossAlign, Insets, LayoutSpec, Length, PictureRef, WidgetInstance};
use taffy::{Dimension, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Picture, Text, Tree, What},
};

impl Tree {
    pub(super) fn image(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let alt = node.text("alt").unwrap_or_default();
        let Some(of) = node.props.get("picture").and_then(PictureRef::from_value) else {
            let alt = self.text(alt, at.size * self.metrics.em, at.role);
            return self.add(Item::new(Some(node.id), alt), self.style(node.layout, at), at).map(drop);
        };
        let alt = Text::new(self.bounded(alt), SMALL * self.metrics.em, Role::Muted, Some(CrossAlign::Center));
        let mut size = [of.width, of.height].map(|side| side as f32);
        let mut style = at.unstretched(self.style(LayoutSpec { padding: Insets::default(), ..node.layout }, at));
        // Of a height alone, it is a picture that has as many pixels.
        if let (Length::Auto, Length::Units(_)) = (node.layout.width, node.layout.height) {
            let high = style.size.height.value().max(1.0);
            size = [high * size[0] / size[1], high];
            style.size.height = Dimension::auto();
        }
        style.max_size.width = Dimension::percent(1.0);
        let picture = What::Picture(Picture {
            of,
            size,
            radii: [PLATE_RADIUS, ROW_RADIUS].map(|lines| lines * self.metrics.line),
            alt,
        });
        self.add(Item::new(Some(node.id), picture), Style { flex_shrink: 0.0, ..style }, at).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, Picture as Png, view};

    use super::*;
    use crate::{Pictured, Rect, layout::Layout, view::testing::*};

    const ALT: &str = "Beans climbing a pole";

    /// An image of `width` by `height` pixels: the start of a PNG, which says so.
    fn image([width, height]: [u32; 2]) -> Node<()> {
        let sides = [width, height].map(u32::to_be_bytes).concat();
        view::image(ALT, &Png::png([b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..]].concat()).unwrap())
    }

    /// The box of the first image in `layout`, where its picture is to be, and its alt's lines.
    fn placed(layout: &Layout) -> (Rect, Rect, usize) {
        let placed = layout.items.iter().find_map(|item| match &item.what {
            What::Picture(picture) => Some((item.rect, picture.within(item.rect), picture.alt.lines.len())),
            _ => None,
        });
        placed.unwrap()
    }

    /// Its box, and the picture in the middle of it, for each way an app sizes it.
    #[test]
    fn a_picture_is_whole_in_the_middle_of_its_box() {
        let page = |node: Node<()>| view::column().child(node);
        let row = |image: Node<()>| view::row().child(image).text("Beans");
        let long = "Beans climb. ".repeat(20);
        let rows = view::column().text("Peas").text("Beans").text("Leek");
        let (own, wide) = ([320, 160], WIDTH as u32 * 2);
        let tall = [6.0 * LINE, 3.0 * LINE];
        for (page, size, shown) in [
            (page(image(own)), [320.0, 160.0], [320.0, 160.0]),
            (page(image([wide, wide / 4])), [WIDTH, WIDTH / 4.0], [WIDTH, WIDTH / 4.0]),
            (page(row(image(own)).into()), [320.0, 160.0], [320.0, 160.0]),
            (page(row(image(own)).text(long.clone()).into()), [320.0, 160.0], [320.0, 160.0]),
            (page(row(image(own)).child(image(own)).text(long).into()), [320.0, 160.0], [320.0, 160.0]),
            (page(row(image([wide, wide / 4])).into()), [WIDTH, WIDTH / 4.0], [WIDTH, WIDTH / 4.0]),
            (page(image(own).width_units(40.0)), [640.0, 320.0], [640.0, 320.0]),
            (page(image(own).height_units(2.0)), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(row(image(own).height_units(2.0)).into()), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image(own).width_units(40.0).height_units(2.0)), [640.0, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image([2000, 500]).height_units(10.0)), [WIDTH, WIDTH / 4.0], [WIDTH, WIDTH / 4.0]),
            (page(image(own)).align(CrossAlign::Stretch), [WIDTH, WIDTH / 2.0], [WIDTH, WIDTH / 2.0]),
            (page(image(own).padding(2.0)), [320.0, 160.0], [320.0, 160.0]),
            (page(row(image([64, 32])).child(rows).align(CrossAlign::Stretch).into()), tall, tall),
        ] {
            let (own, picture, _) = placed(&laid_out(&document(page)));
            for ([from, to], size) in [(own, size), (picture, shown)] {
                assert!([0, 1].iter().all(|&n| near(to[n] - from[n], size[n])), "{from:?} to {to:?}, not {size:?}");
            }
            assert!([0, 1].iter().all(|&n| near(picture[0][n] - own[0][n], own[1][n] - picture[1][n])));
        }
    }

    /// Its alt is in the middle of its place, whole, or not at all if it has no room there.
    #[test]
    fn an_alt_is_in_the_picture_s_place() {
        let layout = laid_out(&document(view::column().child(image([640, 320]))));
        assert_eq!(marks(&layout), [Mark::Picture(ALT)]);
        let view = drawn(&layout, None);
        let text = |view: &crate::View| {
            let quads = all(view).into_iter().filter(|quad| quad.color == Role::Muted.color()).map(|quad| quad.rect);
            quads.reduce(|[a, b], [c, d]| [[a[0].min(c[0]), a[1].min(c[1])], [b[0].max(d[0]), b[1].max(d[1])]])
        };
        let [from, to] = text(&view).unwrap();
        for (n, middle) in [320.0, 160.0].into_iter().enumerate() {
            assert!(((from[n] + to[n]) / 2.0 - middle).abs() < 0.5 * EM, "{from:?} to {to:?}");
        }
        for (size, lines) in [([640, 320], 1), ([150, 150], 3), ([150, 80], 0), ([300, 30], 0), ([20, 300], 0)] {
            let layout = laid_out(&document(view::column().child(image(size))));
            let (_, [from, to], shown) = placed(&layout);
            assert_eq!(shown, lines, "{size:?}");
            let view = drawn(&layout, None);
            assert_eq!(text(&view).is_some(), shown > 0);
            assert!(text(&view).is_none_or(|[a, b]| a[1] > from[1] - 1.0 && b[1] < to[1] + 1.0), "{size:?}");
        }
        assert_readable(view::column().child(image([640, 320])));
    }

    /// An image that names no picture is its alt, as a text.
    #[test]
    fn an_image_of_no_picture_is_its_alt() {
        let mut document = document(view::column().child(image([640, 320])));
        document.root.children[0].props.remove("picture");
        let layout = laid_out(&document);
        assert_eq!(marks(&layout), [Mark::Text(ALT, Role::Text)]);
    }

    /// A picture is the ink after what is in its place, cut where it is scrolled out of sight, and by
    /// a third as bright under a dialog; round as what it is on.
    #[test]
    fn a_picture_is_the_ink_after_what_is_in_its_place() {
        let pictured = |page: Node<()>| {
            let (.., view) = shown(page);
            assert_in_panel(&view);
            let level = &view.levels()[0];
            let [Pictured { instead, size, radius, .. }] = &level.pictures[..] else { panic!("{:?}", level.pictures) };
            (level.ink[instead.end], *size, *radius)
        };
        let page = || view::column().child(image([320, 160]));
        let (quad, size, radius) = pictured(page().into());
        assert_eq!(
            (quad.uv, quad.color, size, radius),
            ([[0.0; 2], [1.0; 2]], [255; 4], [320.0, 160.0], PLATE_RADIUS * LINE)
        );
        assert_eq!(quad.rect[1][0] - quad.rect[0][0], 320.0);
        let (_, _, radius) = pictured(view::card().body(image([320, 160])).build());
        assert_eq!(radius, ROW_RADIUS * LINE);
        let (_, _, radius) = pictured(view::column().child(image([320, 30])).into());
        assert_eq!(radius, 5.0);
        let high = HEIGHT as u32 * 2;
        let (quad, size, _) = pictured(view::scroll().child(image([320, high])).build());
        assert!(quad.uv[0] == [0.0; 2] && quad.uv[1][0] == 1.0 && near(quad.uv[1][1], 0.5), "{quad:?}");
        assert_eq!(size, [320.0, high as f32]);
        let (quad, ..) = pictured(page().child(view::dialog().body(view::text("Lend")).build()).into());
        assert_eq!(quad.color, [85, 85, 85, 255]);
    }

    /// Whatever an app says of its size, an image is drawn as it can be.
    #[test]
    fn an_image_of_any_size_is_drawn() {
        let page = |image: Node<()>| laid_out(&document(view::column().child(image)));
        let layouts: Vec<Layout> = [[1, 1], [1, 8192], [8192, 1], [8192, 8192]]
            .into_iter()
            .flat_map(|size| {
                let given = [[0.0, 0.0], [0.0, 3.0], [1e9, 1e9], [1e-9, 5.0]];
                let given = given.map(|[wide, high]| page(image(size).width_units(wide).height_units(high)));
                let high = [0.0, 1e9].map(|high| page(image(size).height_units(high)));
                given.into_iter().chain(high).chain([page(image(size).grow(1.0))])
            })
            .collect();
        layouts.iter().for_each(|layout| assert_in_panel(&drawn(layout, None)));
    }
}
