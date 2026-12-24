//! `s4.image`: a picture, whole, in the middle of its box, which has the picture's shape if the
//! app gives it one side or none: then it is as wide as the picture has pixels, as far as there is
//! room. Its padding is dropped. As panels draw no pictures yet, its alt is in the picture's
//! place, on a plain surface; an image that names no picture is its alt, a text.

use s4_protocol::{CrossAlign, Insets, LayoutSpec, PictureRef, WidgetInstance};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Picture, Text, Tree, What},
};

impl Tree {
    pub(super) fn image(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let alt = node.text("alt").unwrap_or_default();
        let Some(PictureRef { width, height, .. }) = node.props.get("picture").and_then(PictureRef::from_value) else {
            let alt = self.text(alt, at.size * self.metrics.em, at.role);
            return self.add(Item::new(Some(node.id), alt), self.style(node.layout, at), at).map(drop);
        };
        let alt = Text::new(self.bounded(alt), SMALL * self.metrics.em, Role::Muted, Some(CrossAlign::Center));
        let picture = What::Picture(Picture { size: [width, height].map(|side| side as f32), alt });
        let style = self.style(LayoutSpec { padding: Insets::default(), ..node.layout }, at);
        self.add(Item::new(Some(node.id), picture), at.unstretched(style), at).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, Picture as Png, view};

    use super::*;
    use crate::{Rect, layout::Layout, view::testing::*};

    const ALT: &str = "Beans climbing a pole";

    /// An image of `width` by `height` pixels: the start of a PNG, which says so.
    fn image([width, height]: [u32; 2]) -> Node<()> {
        let sides = [width, height].map(u32::to_be_bytes).concat();
        view::image(ALT, &Png::png([b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR", &sides[..]].concat()).unwrap())
    }

    /// The box of the image in `page`, where its picture is to be, and its alt's lines.
    fn placed(page: impl Into<Node<()>>) -> (Rect, Rect, usize) {
        let layout = laid_out(&document(page));
        let placed = layout.items.iter().find_map(|item| match &item.what {
            What::Picture(picture) => Some((item.rect, picture.within(item.rect), picture.alt.lines.len())),
            _ => None,
        });
        placed.unwrap()
    }

    /// Its box has the picture's shape: of the size of its pixels, as far as there is room, or of
    /// the one side the app gives; only with two, or where its parent says that it stretches, is the
    /// picture in the middle of a larger one.
    #[test]
    fn a_picture_is_whole_in_the_middle_of_its_box() {
        let page = |image: Node<()>| view::column().child(image);
        let row = |image: Node<()>| page(view::row().child(image).text("Beans").into());
        let (own, wide) = ([320, 160], WIDTH as u32 * 2);
        for (page, size, shown) in [
            (page(image(own)), [320.0, 160.0], [320.0, 160.0]),
            (page(image([wide, wide / 4])), [WIDTH, WIDTH / 4.0], [WIDTH, WIDTH / 4.0]),
            (row(image(own)), [320.0, 160.0], [320.0, 160.0]),
            (page(image(own).width_units(40.0)), [640.0, 320.0], [640.0, 320.0]),
            (page(image(own).height_units(2.0)), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (row(image(own).height_units(2.0)), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image(own).width_units(40.0).height_units(2.0)), [640.0, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image(own)).align(CrossAlign::Stretch), [WIDTH, WIDTH / 2.0], [WIDTH, WIDTH / 2.0]),
            (page(image(own).padding(2.0)), [320.0, 160.0], [320.0, 160.0]),
        ] {
            let (own, picture, _) = placed(page);
            for ([from, to], size) in [(own, size), (picture, shown)] {
                assert!([0, 1].iter().all(|&n| near(to[n] - from[n], size[n])), "{from:?} to {to:?}, not {size:?}");
            }
            assert!([0, 1].iter().all(|&n| near(picture[0][n] - own[0][n], own[1][n] - picture[1][n])));
        }
    }

    /// Its alt is in the middle of its place, as many whole lines as have room there, and none if a
    /// word has none.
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
        for (size, lines) in [([640, 320], 1), ([150, 150], 3), ([150, 80], 2), ([300, 30], 0), ([20, 300], 0)] {
            let (_, [from, to], shown) = placed(view::column().child(image(size)));
            assert_eq!(shown, lines, "{size:?}");
            let view = drawn(&laid_out(&document(view::column().child(image(size)))), None);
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

    /// Whatever an app says of its size, an image is drawn as it can be.
    #[test]
    fn an_image_of_any_size_is_drawn() {
        let page = |image: Node<()>| laid_out(&document(view::column().child(image)));
        let layouts: Vec<Layout> = [[1, 1], [1, 8192], [8192, 1], [8192, 8192]]
            .into_iter()
            .flat_map(|size| {
                let given = [[0.0, 0.0], [0.0, 3.0], [1e9, 1e9], [1e-9, 5.0]];
                let given = given.map(|[wide, high]| page(image(size).width_units(wide).height_units(high)));
                given.into_iter().chain([page(image(size).height_units(1e9)), page(image(size).grow(1.0))])
            })
            .collect();
        layouts.iter().for_each(|layout| assert_in_panel(&drawn(layout, None)));
    }
}
