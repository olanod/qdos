//! `s4.image`: a picture, whole, in the middle of its box. One side that the app gives, or a parent
//! that stretches it, gives the other by the picture's shape; with neither it is as wide as the
//! picture has pixels. A side that the app gives is not stretched, and with one of 0 the image is an
//! empty box. It is no wider than its parent, and in a row it leaves room for what is beside it
//! ([`layout`](crate::layout)); and then it is less high too. Its padding is dropped. Its corners are
//! round as a plate's, and on a plate as a row's. With the focus it is as much smaller
//! as the ring needs, still whole. Its alt is in its place until the picture is there, on a plain
//! surface, if all of it has room; an image that names no picture is its alt, a text.

use s4_protocol::{CrossAlign, Insets, LayoutSpec, Length, PictureRef, WidgetInstance};
use taffy::Dimension;

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Picture, Surface, Text, Tree, What},
};

impl Tree {
    pub(super) fn image(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let alt = node.text("alt").unwrap_or_default();
        let Some(of) = node.props.get("picture").and_then(PictureRef::from_value) else {
            let alt = self.text(alt, at.size * self.metrics.em, at.role);
            return self.add(Item::new(Some(node.id), alt), self.style(node.layout, at), at).map(drop);
        };
        let mut style = at.unstretched(self.style(LayoutSpec { padding: Insets::default(), ..node.layout }, at));
        // One that the app gives no room shows nothing, and is not missing.
        let none = |side| matches!(side, Length::Units(size) | Length::Fraction(size) if size.get() == 0.0);
        if none(node.layout.width) || none(node.layout.height) {
            let room = What::Box(Surface::NONE);
            return self.add(Item::new(Some(node.id), room), style, at).map(drop);
        }
        let alt = Text::new(self.bounded(alt), SMALL * self.metrics.em, Role::Muted, Some(CrossAlign::Center));
        let [width, height] = [of.width, of.height].map(|side| side as f32);
        let mut wide = width;
        // As one with both sides given would else be as wide as that.
        style.max_size.width = Dimension::percent(1.0);
        // Of one side alone, it is a picture that has as many pixels, so that it is smaller where its
        // parent is.
        match (node.layout.width, node.layout.height) {
            (Length::Auto, Length::Units(_)) => {
                wide = style.size.height.value() * width / height;
                (style.max_size.height, style.size.height) = (style.size.height, Dimension::auto());
            }
            (Length::Units(_), Length::Auto) => {
                wide = style.size.width.value();
                (style.max_size.width, style.size.width) = (style.size.width, Dimension::auto());
            }
            _ => {}
        }
        // Not wider than the panel, or a box with a large one would leave less to what is beside it.
        let wide = wide.clamp(1.0, self.metrics.width.max(1.0));
        let picture = What::Picture(Picture {
            of,
            size: [wide, wide * height / width],
            radii: [PLATE_RADIUS, ROW_RADIUS].map(|lines| lines * self.metrics.line),
            alt,
        });
        self.add(Item::new(Some(node.id), picture), style, at).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::MainAlign;
    use s4_rui::{Command, Node, view};

    use super::*;
    use crate::{Pictured, Rect, layout::Layout, view::testing::*};

    const ALT: &str = "Beans climbing a pole";

    /// An image of a picture of so many pixels.
    fn image(size: [u32; 2]) -> Node<()> {
        view::image(ALT, &png(size))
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
            (page(row(image([160, 80])).child(image(own)).text(long.clone()).into()), [160.0, 80.0], [160.0, 80.0]),
            (page(view::row().child(image([wide, wide / 4])).into()), [WIDTH, WIDTH / 4.0], [WIDTH, WIDTH / 4.0]),
            (page(image(own).width_units(40.0)), [640.0, 320.0], [640.0, 320.0]),
            (page(image(own).height_units(2.0)), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(row(image(own).height_units(2.0)).into()), [4.0 * LINE, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image(own).width_units(40.0).height_units(2.0)), [640.0, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(image(own).width_units(100.0)), [WIDTH, WIDTH / 2.0], [WIDTH, WIDTH / 2.0]),
            (page(image(own).width_units(100.0).height_units(2.0)), [WIDTH, 2.0 * LINE], [4.0 * LINE, 2.0 * LINE]),
            (page(row(image(own).width_units(10.0)).into()), [160.0, 80.0], [160.0, 80.0]),
            (page(image(own)).text(long.repeat(9)), [320.0, 160.0], [320.0, 160.0]),
            (
                page(image(own).height_units(2.0)).text(long.repeat(9)),
                [4.0 * LINE, 2.0 * LINE],
                [4.0 * LINE, 2.0 * LINE],
            ),
            (page(image(own).width_units(10.0)).text(long.repeat(9)), [160.0, 80.0], [160.0, 80.0]),
            (
                page(image(own).height_units(2.0)).align(CrossAlign::Stretch),
                [WIDTH, 2.0 * LINE],
                [4.0 * LINE, 2.0 * LINE],
            ),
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

    /// A picture beside something takes two thirds of the panel's width at most, needed or not, and less
    /// only where nothing else gives way; and what still has no room is counted.
    #[test]
    fn a_picture_gives_way_only_where_nothing_else_does() {
        let row = |pictures: &[[u32; 2]], beside: Node<()>| {
            let row = pictures.iter().fold(view::row(), |row, &size| row.child(image(size)));
            laid_out(&document(view::column().child(row.child(beside))))
        };
        let long = "Beans climb. ".repeat(5);
        let most = 60;
        for (pictures, text, wide, cut) in [
            (&[[320, 160]][..], &*long, 320.0..320.0, false),
            (&[[320, 160]; 3], "Beans", 190.0..WIDTH / 3.0, false),
            (&[[600, 300]], &long, 2.0 * WIDTH / 3.0..2.0 * WIDTH / 3.0, false),
            (&[[600, 300]; 8], &long, 2.0 * LINE..WIDTH / 8.0, false),
            (&[[32, 32], [600, 300]], &long, 32.0..32.0, false),
            (&vec![[600, 300]; most], &long, 2.0 * LINE..2.0 * LINE, true),
        ] {
            let layout = row(pictures, view::text(text));
            let ([from, to], picture, _) = placed(&layout);
            assert!(
                (wide.start - 0.5..wide.end + 0.5).contains(&(to[0] - from[0])),
                "{from:?} to {to:?}, not {wide:?}"
            );
            assert!(near(picture[1][1] - picture[0][1], to[1] - from[1]), "{picture:?} in {from:?} to {to:?}");
            let past = layout.items.iter().any(|item| item.rect[1][0] > WIDTH + 1.0);
            assert_eq!((past, drawn(&layout, None).cut()), (cut, cut), "{} of {text}", pictures.len());
        }
        // Also one that is a part of the row, beside more than has room there.
        for (part, buttons, wide) in [(false, 9, 2.0 * LINE), (true, 9, 2.0 * LINE), (true, 1, WIDTH / 2.0)] {
            let image = if part { image([600, 300]).width_fraction(0.5) } else { image([600, 300]) };
            let row = (0..buttons).fold(view::row().child(image), |row, _| row.button("Water the beans", ()));
            let ([from, to], ..) = placed(&laid_out(&document(view::column().child(row))));
            assert!(near(to[0] - from[0], wide), "{from:?} to {to:?}, not {wide}");
        }
        // What is in a scroll needs no room by itself.
        for (pictures, cut) in [(&[[1280, 320]][..], false), (&[[1280, 320]; 2], true)] {
            let scroll = view::column().child(view::scroll().text(long.clone()));
            assert_eq!(drawn(&row(pictures, scroll.into()), None).cut(), cut, "{} of a scroll", pictures.len());
        }
        // However many pixels it has, what is beside its box keeps as much as with one as wide as the panel.
        let boxed = |size| {
            let layout = row(&[], view::row().child(view::column().child(image(size))).text(long.clone()).into());
            placed(&layout).0
        };
        assert_eq!(boxed([WIDTH as u32 * 8, WIDTH as u32]), boxed([WIDTH as u32, WIDTH as u32 / 8]));
        // Of a height alone it is no wider than the panel, where nothing tells it a width.
        let thin = view::row().child(view::row().child(image([4096, 1]).height_units(2.0)));
        let ([from, to], ..) = placed(&laid_out(&document(thin)));
        assert!(to[0] - from[0] <= WIDTH);
    }

    /// What of its box around it has no room is not missing, as nothing shows there; what of the picture
    /// is, and all of one that is left less than a pixel.
    #[test]
    fn a_picture_is_cut_where_it_shows() {
        for (lines, cut) in [(20.0, false), (22.0, true), (30.0, true)] {
            let image = image([320, 160]).width_units(10.0).height_units(lines);
            // 80 pixels high, in the middle.
            let bottom = (lines as f32 * LINE + 80.0) / 2.0;
            let layout = laid_out(&document(view::column().child(view::row().child(image))));
            let (own, picture, _) = placed(&layout);
            assert!(own[1][1] > HEIGHT && near(picture[1][1], bottom), "{own:?} {picture:?}");
            assert_eq!(drawn(&layout, None).cut(), cut, "{lines} lines");
        }
        // Past the first edge, and in a card that is too low for it.
        let cut = |page: Node<()>| drawn(&laid_out(&document(page)), None).cut();
        let end = |count| {
            let images = (0..count).fold(view::column(), |page, _| page.child(image([320, 160])));
            cut(images.justify(MainAlign::End).into())
        };
        assert!(end(3) && !end(2));
        let card =
            |high| cut(view::column().child(view::card().body(image([320, 160])).build().height_units(high)).into());
        assert!(card(4.0) && !card(9.0));
        // Its box leaves it nothing; but not where the app itself gives it none.
        let boxed =
            |image: Node<()>| cut(view::column().child(view::row().child(image).build().width_units(0.0)).into());
        let own = || image([320, 160]);
        assert!(boxed(own()));
        for none in [own().width_units(0.0), own().height_units(0.0), own().width_fraction(0.0)] {
            assert!(!cut(view::column().child(none).into()));
        }
        // One that is a pixel high is there, also where rounding takes a little of that.
        for left in (1..20).map(|n| 0.37 * f64::from(n)) {
            let row = view::row().child(view::column().width_units(left)).child(image([30, 3]).width_units(0.625));
            assert!(!cut(view::column().child(row).into()), "{left}");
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

    /// With the focus a picture is still whole, not squeezed, and clear of the ring; and nothing around it
    /// moves.
    #[test]
    fn a_picture_with_the_focus_is_whole() {
        for size in [[320, 160], [64, 32], [24, 12], [32, 32], [30, 300]] {
            let go = Command::new("go", "Go", ()).unwrap();
            let image = image(size).invoke("go").unwrap();
            let page = view::column().command(go).unwrap().row(|row| row.child(image).text("Peas")).text("Beans");
            let layout = laid_out(&document(page));
            let (own, ..) = placed(&layout);
            let target = layout.items.iter().find_map(|item| item.target());
            let drawn = [None, target].map(|focus| {
                let view = drawn(&layout, focus);
                assert!(!view.cut());
                let level = &view.levels()[0];
                let texts = level.ink.iter().filter(|quad| quad.color == Role::Text.color()).copied();
                let [Pictured { instead, size, .. }] = &level.pictures[..] else { panic!("{:?}", level.pictures) };
                (level.ink[instead.end], *size, texts.collect::<Vec<_>>())
            });
            let [(at_rest, own_size, texts), (focused, small, beside)] = drawn;
            assert_eq!((at_rest.rect, own_size, texts), (own, size.map(|side| side as f32), beside));
            assert_eq!([at_rest.uv, focused.uv], [[[0.0; 2], [1.0; 2]]; 2]);
            let [across, down] = [0, 1].map(|n| small[n] / own_size[n]);
            assert!(near(across * 100.0, down * 100.0) && across > 0.0, "{small:?} of {size:?}");
            // As large as fits within the ring and its gap, 5 pixels, in the middle.
            let aside = [0, 1].map(|n| (own_size[n] - small[n]) / 2.0);
            assert!(near(aside[0].min(aside[1]), 5.0), "{aside:?} of {size:?}");
            assert!([0, 1].iter().all(|&n| near(focused.rect[0][n] - own[0][n], aside[n])));
        }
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
