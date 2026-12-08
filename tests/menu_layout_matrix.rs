//! Headless viewport matrix for the offline menu: layout and paint agreement.
//!
//! This is a black-box test of the public `lithicraft::ui` and
//! `lithicraft::ui::paint` APIs across representative logical viewport sizes
//! and fractional scale factors. It models only the arithmetic a window host
//! is documented to do:
//!
//! * a logical size becomes physical pixels by multiplying by the scale factor
//!   and rounding to whole pixels (winit's `LogicalSize::to_physical`);
//! * the host then reports the drawable area in logical pixels by dividing the
//!   physical size by the scale factor (winit's `PhysicalSize::to_logical`);
//! * the menu is laid out in those logical pixels and painted at the physical
//!   pixel size.
//!
//! No window, compositor, GPU or desktop event is involved, so nothing here
//! claims anything about physical display behaviour. The matrix is deliberately
//! small: a handful of sizes (16:9 large/base/small, 4:3, portrait, the
//! narrowest size at which the full column still fits with its edge margin, a
//! short window that exercises the vertical panel clamp, and one odd size that
//! makes the physical round-trip land on a fractional logical size) crossed with
//! the scale factors stock desktops use (100%, 125%, 150%, 175%, 200%).

use lithicraft::ui::layout::{EDGE_MARGIN, HEADING_GAP, MENU_WIDTH, PANEL_PADDING, ROW_GAP};
use lithicraft::ui::paint::{
    self, BORDER, Image, LABEL_INK, LABEL_VALUE_GUTTER, PALETTE, Rgb, TEXT_INSET, VALUE_INK, font,
};
use lithicraft::ui::{
    Align, InputEvent, Item, Key, Layout, Menu, OptionId, Options, Point, Rect, Row, Scene, Screen,
    Size, Style, Target,
};

/// Nominal logical viewport sizes, in logical pixels.
const VIEWPORTS: [(u32, u32); 9] = [
    (1280, 720),
    (960, 540),
    (800, 600),
    (640, 360),
    (480, 270),
    (464, 264),
    (640, 240),
    (360, 640),
    (961, 541),
];

/// Scale factors stock desktops use.
const SCALE_FACTORS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

/// One matrix entry: the logical size the host ends up reporting, the physical
/// size it paints, and the factor between them.
#[derive(Clone, Copy, Debug)]
struct Case {
    nominal: (u32, u32),
    factor: f64,
    physical: (u32, u32),
    logical: Size,
}

impl Case {
    fn label(&self) -> String {
        format!(
            "{}x{} @ {:.2} -> logical {:.3}x{:.3}, physical {}x{}",
            self.nominal.0,
            self.nominal.1,
            self.factor,
            self.logical.width,
            self.logical.height,
            self.physical.0,
            self.physical.1
        )
    }
}

/// Build the matrix the way a host would: logical -> rounded physical, then
/// physical -> logical for the drawable area.
fn matrix() -> Vec<Case> {
    let mut cases = Vec::new();
    for (width, height) in VIEWPORTS {
        for factor in SCALE_FACTORS {
            let physical = (
                (f64::from(width) * factor).round() as u32,
                (f64::from(height) * factor).round() as u32,
            );
            let logical = Size {
                width: (f64::from(physical.0) / factor) as f32,
                height: (f64::from(physical.1) / factor) as f32,
            };
            cases.push(Case {
                nominal: (width, height),
                factor,
                physical,
                logical,
            });
        }
    }
    cases
}

fn approx(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() <= 1e-3 * (1.0 + expected.abs())
}

fn rect_approx(actual: Rect, expected: Rect) -> bool {
    approx(actual.x, expected.x)
        && approx(actual.y, expected.y)
        && approx(actual.width, expected.width)
        && approx(actual.height, expected.height)
}

/// The scale `paint::paint_scene` applies: one factor per axis plus the uniform
/// unit used for borders, insets and glyphs. Reimplemented here so the test can
/// predict where paint should put a plate; the assertions below compare that
/// prediction with what the public painter actually produced.
#[derive(Clone, Copy)]
struct PaintScale {
    x: f32,
    y: f32,
    unit: f32,
}

impl PaintScale {
    fn new(scene: &Scene, width: u32, height: u32) -> Self {
        let axis = |pixels: u32, logical: f32| -> f32 {
            if logical.is_finite() && logical > 0.0 {
                pixels as f32 / logical
            } else {
                1.0
            }
        };
        let x = axis(width, scene.size.width);
        let y = axis(height, scene.size.height);
        Self {
            x,
            y,
            unit: x.min(y),
        }
    }

    fn rect(self, rect: Rect) -> Rect {
        rect.scaled(self.x, self.y)
    }

    fn length(self, base: u32) -> u32 {
        ((base as f32) * self.unit).round().max(1.0) as u32
    }
}

/// The pixel cells `Image` rounds a logical rectangle to.
fn cells(rect: Rect, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let clamp = |value: f32, limit: u32| -> u32 {
        if value.is_finite() {
            value.round().clamp(0.0, limit as f32) as u32
        } else {
            0
        }
    };
    (
        clamp(rect.x, width),
        clamp(rect.y, height),
        clamp(rect.right(), width),
        clamp(rect.bottom(), height),
    )
}

/// Logical horizontal extent of a text item's glyphs, before the painter rounds
/// them to whole pixels. Matches the alignment rule `paint::draw_text` applies.
fn text_bounds(item: &Item) -> (f32, f32) {
    let text = item.text.as_deref().expect("text_bounds needs a text item");
    let width = font::text_width(text, paint::base_glyph_scale(item.style)) as f32;
    let inset = TEXT_INSET as f32;
    match item.align {
        Align::Start => (item.rect.x + inset, item.rect.x + inset + width),
        Align::End => (item.rect.right() - inset - width, item.rect.right() - inset),
        Align::Center => {
            let x = item.rect.x + (item.rect.width - width) * 0.5;
            (x, x + width)
        }
    }
}

/// A menu, its layout, display list and painted frame for one matrix entry and
/// one screen.
struct Scenario {
    case: Case,
    screen: Screen,
    menu: Menu,
    layout: Layout,
    scene: Scene,
    image: Image,
}

impl Scenario {
    fn new(case: Case, screen: Screen) -> Self {
        let mut menu = Menu::new(case.logical);
        if screen == Screen::Settings {
            // Keyboard navigation only: no pointer state, so the painted
            // highlight is the keyboard focus and nothing else.
            for key in [Key::Down, Key::Enter] {
                assert_eq!(menu.handle(InputEvent::Key { key, pressed: true }), None);
            }
            assert_eq!(menu.screen(), Screen::Settings);
        }
        let layout = menu.layout();
        let scene = menu.scene();
        let image = paint::render_scene(&scene, case.physical.0, case.physical.1);
        Self {
            case,
            screen,
            menu,
            layout,
            scene,
            image,
        }
    }

    fn label(&self) -> String {
        format!("{:?} {}", self.screen, self.case.label())
    }

    fn scale(&self) -> PaintScale {
        PaintScale::new(&self.scene, self.image.width, self.image.height)
    }
}

fn push(violations: &mut Vec<String>, label: &str, message: String) {
    if violations.len() < 40 {
        violations.push(format!("{label}: {message}"));
    } else if violations.len() == 40 {
        violations.push(format!("{label}: ... further violations elided"));
    }
}

fn check(
    condition: bool,
    violations: &mut Vec<String>,
    label: &str,
    message: impl FnOnce() -> String,
) {
    if !condition {
        push(violations, label, message());
    }
}

#[test]
fn layout_geometry_holds_across_the_viewport_matrix() {
    let mut violations = Vec::new();
    for case in matrix() {
        for screen in [Screen::Title, Screen::Settings] {
            let scenario = Scenario::new(case, screen);
            let label = scenario.label();
            check_geometry(&scenario, &mut violations, &label);
        }
    }
    assert!(
        violations.is_empty(),
        "menu layout violations:\n{}",
        violations.join("\n")
    );
}

fn check_geometry(scenario: &Scenario, violations: &mut Vec<String>, label: &str) {
    let layout = &scenario.layout;
    let size = scenario.case.logical;

    check(
        approx(layout.size.width, scenario.menu.size().width)
            && approx(layout.size.height, scenario.menu.size().height),
        violations,
        label,
        || {
            format!(
                "layout size {:?} disagrees with menu size {:?}",
                layout.size,
                scenario.menu.size()
            )
        },
    );

    // The column is the menu width, squeezed to leave the edge margin.
    let expected_width = MENU_WIDTH.min((size.width - 2.0 * EDGE_MARGIN).max(0.0));
    let first = layout.slots.first().expect("both screens have rows").rect;
    let expected_x = ((size.width - expected_width) * 0.5).max(0.0);
    check(
        approx(first.width, expected_width),
        violations,
        label,
        || format!("column width {} != expected {expected_width}", first.width),
    );
    check(approx(first.x, expected_x), violations, label, || {
        format!("column x {} != expected {expected_x}", first.x)
    });
    for slot in &layout.slots {
        check(
            approx(slot.rect.x, first.x) && approx(slot.rect.width, first.width),
            violations,
            label,
            || {
                format!(
                    "row {:?} does not share the column rect {:?}",
                    slot.row, slot.rect
                )
            },
        );
    }

    // Row order and gaps are the documented constants, independent of size.
    for pair in layout.slots.windows(2) {
        let gap = pair[1].rect.y - pair[0].rect.bottom();
        let expected = match pair[0].row {
            Row::Heading(_) => HEADING_GAP,
            _ => ROW_GAP,
        };
        check(approx(gap, expected), violations, label, || {
            format!("gap after {:?} is {gap}, expected {expected}", pair[0].row)
        });
        check(
            pair[1].rect.y >= pair[0].rect.bottom(),
            violations,
            label,
            || format!("rows overlap: {:?} then {:?}", pair[0].row, pair[1].row),
        );
    }

    let total = layout.slots.last().expect("rows exist").rect.bottom() - first.y;
    if size.height >= total {
        let expected_top = ((size.height - total) * 0.5).max(0.0);
        check(approx(first.y, expected_top), violations, label, || {
            format!("rows top {} != centred {expected_top}", first.y)
        });
        // When the whole panel also fits, it encloses every row with the
        // documented padding on all four sides.
        if size.height >= total + 2.0 * PANEL_PADDING && size.width >= 2.0 * EDGE_MARGIN {
            let expected_panel = Rect::new(
                (first.x - PANEL_PADDING).max(0.0),
                (first.y - PANEL_PADDING).max(0.0),
                first.width + 2.0 * PANEL_PADDING,
                total + 2.0 * PANEL_PADDING,
            );
            check(
                rect_approx(layout.panel, expected_panel),
                violations,
                label,
                || {
                    format!(
                        "panel {:?} != padded column {expected_panel:?}",
                        layout.panel
                    )
                },
            );
        }
        for slot in &layout.slots {
            check(
                layout.panel.x <= slot.rect.x
                    && slot.rect.right() <= layout.panel.right()
                    && layout.panel.y <= slot.rect.y
                    && slot.rect.bottom() <= layout.panel.bottom(),
                violations,
                label,
                || {
                    format!(
                        "panel {:?} does not enclose row {:?}",
                        layout.panel, slot.rect
                    )
                },
            );
        }
    }
    check(
        layout.panel.x >= 0.0
            && layout.panel.right() <= size.width + 1e-3
            && layout.panel.y >= 0.0
            && layout.panel.bottom() <= size.height + 1e-3,
        violations,
        label,
        || {
            format!(
                "panel {:?} leaves the {}x{} viewport",
                layout.panel, size.width, size.height
            )
        },
    );

    // Every focusable target exists once, its centre hits it, and the padding
    // outside a row hits nothing.
    check(layout.targets.len() == 3, violations, label, || {
        format!("expected 3 targets, got {}", layout.targets.len())
    });
    for target in &layout.targets {
        let rect = layout
            .rect_of(*target)
            .unwrap_or_else(|| panic!("{label}: target {target:?} has no rect"));
        check(
            layout.target_at(rect.center()) == Some(*target),
            violations,
            label,
            || {
                format!(
                    "centre of {target:?} hits {:?}",
                    layout.target_at(rect.center())
                )
            },
        );
        let outside = Rect::new(
            layout.panel.x + 1.0,
            rect.center().y,
            (rect.x - layout.panel.x - 2.0).max(0.0),
            rect.height,
        );
        if outside.width > 1.0 {
            check(
                layout.target_at(outside.center()).is_none(),
                violations,
                label,
                || format!("panel padding next to {target:?} hit-tested a row"),
            );
        }
    }
    for (index, target) in layout.targets.iter().enumerate() {
        check(
            layout.index_of(*target) == Some(index),
            violations,
            label,
            || format!("index_of({target:?}) is not {index}"),
        );
    }

    // The display list and the hit-test layout are the same rectangles.
    check(
        scenario.scene.size == layout.size && scenario.scene.screen == scenario.screen,
        violations,
        label,
        || "scene size/screen disagrees with the layout".to_owned(),
    );
    for slot in &layout.slots {
        match slot.row {
            Row::Heading(label_text) => {
                check(
                    scenario.scene.items.iter().any(|item| {
                        item.rect == slot.rect
                            && item.style == Style::Heading
                            && item.text.as_deref() == Some(label_text)
                    }),
                    violations,
                    label,
                    || format!("no heading item for {label_text:?} at {:?}", slot.rect),
                );
            }
            Row::Button { label: text, .. } => {
                check(
                    scenario.scene.items.iter().any(|item| {
                        item.rect == slot.rect
                            && item.style.has_plate()
                            && item.text.as_deref() == Some(text)
                    }),
                    violations,
                    label,
                    || format!("no button item for {text:?} at {:?}", slot.rect),
                );
            }
            Row::Option { id, label: text } => {
                check(
                    scenario.scene.items.iter().any(|item| {
                        item.rect == slot.rect && item.text.is_none() && item.style.has_plate()
                    }),
                    violations,
                    label,
                    || format!("no option plate for {id:?} at {:?}", slot.rect),
                );
                check(
                    scenario.scene.items.iter().any(|item| {
                        item.rect == slot.rect
                            && item.style == Style::Label
                            && item.text.as_deref() == Some(text)
                    }),
                    violations,
                    label,
                    || format!("no option label for {id:?}"),
                );
                check(
                    scenario.scene.items.iter().any(|item| {
                        item.rect == slot.rect && item.style == Style::Value && item.text.is_some()
                    }),
                    violations,
                    label,
                    || format!("no option value for {id:?}"),
                );
                // The label and value share the row. This is a logical-only
                // guard at the default options: the painted separation, which
                // has to survive whole-pixel glyph rounding at fractional
                // scale factors, is asserted by
                // `label_ink_never_reaches_the_value_ink_in_a_squeezed_row`.
                let label_item = scenario.scene.items.iter().find(|item| {
                    item.rect == slot.rect
                        && item.style == Style::Label
                        && item.text.as_deref() == Some(text)
                });
                let value_item = scenario.scene.items.iter().find(|item| {
                    item.rect == slot.rect && item.style == Style::Value && item.text.is_some()
                });
                if let (Some(label_item), Some(value_item)) = (label_item, value_item) {
                    let (label_left, label_right) = text_bounds(label_item);
                    let (value_left, value_right) = text_bounds(value_item);
                    check(label_right <= value_left + 0.02, violations, label, || {
                        format!(
                            "label [{label_left:.1}, {label_right:.1}] overlaps value [{value_left:.1}, {value_right:.1}]"
                        )
                    });
                }
            }
        }
    }
}

#[test]
fn paint_follows_the_layout_at_fractional_scale_factors() {
    let mut violations = Vec::new();
    for case in matrix() {
        for screen in [Screen::Title, Screen::Settings] {
            let scenario = Scenario::new(case, screen);
            let label = scenario.label();
            check_paint(&scenario, &mut violations, &label);
        }
    }
    assert!(
        violations.is_empty(),
        "menu paint violations:\n{}",
        violations.join("\n")
    );
}

fn check_paint(scenario: &Scenario, violations: &mut Vec<String>, label: &str) {
    let image = &scenario.image;
    let (width, height) = (image.width, image.height);
    let scale = scenario.scale();

    check(
        (width, height) == scenario.case.physical,
        violations,
        label,
        || {
            format!(
                "painted {}x{} but the physical drawable is {}x{}",
                width, height, scenario.case.physical.0, scenario.case.physical.1
            )
        },
    );
    if width == 0 || height == 0 {
        push(violations, label, "empty physical size".to_owned());
        return;
    }

    // The backdrop covers the frame, including the corners the panel never
    // reaches.
    for (x, y) in [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ] {
        check(
            image.pixel(x, y) == paint::BACKDROP,
            violations,
            label,
            || {
                format!(
                    "corner ({x}, {y}) is {:?}, not the backdrop",
                    image.pixel(x, y)
                )
            },
        );
    }

    // The panel is the same padded column as the layout, just in pixels.
    let panel_cells = cells(scale.rect(scenario.layout.panel), width, height);
    let (pl, pt, pr, pb) = panel_cells;
    if pr > pl && pb > pt {
        check(
            image.pixel((pl + pr) / 2, pt) == paint::PANEL_BORDER,
            violations,
            label,
            || {
                format!(
                    "panel top border at ({}, {pt}) is {:?}",
                    (pl + pr) / 2,
                    image.pixel((pl + pr) / 2, pt)
                )
            },
        );
        let first_cells = cells(
            scale.rect(scenario.layout.slots.first().expect("rows exist").rect),
            width,
            height,
        );
        let pad_x = (pl + first_cells.0) / 2;
        let pad_y = (pt + pb) / 2;
        if pad_x > pl && pad_x < first_cells.0 && pad_y > pt && pad_y < pb {
            check(
                image.pixel(pad_x, pad_y) == paint::PANEL_FILL,
                violations,
                label,
                || {
                    format!(
                        "panel padding at ({pad_x}, {pad_y}) is {:?}",
                        image.pixel(pad_x, pad_y)
                    )
                },
            );
        }
    }

    // Each focusable row paints the plate its style names, at the rectangle
    // the shared layout gave the row.
    let focused = scenario.menu.focused();
    for slot in &scenario.layout.slots {
        let Some(target) = slot.target() else {
            continue;
        };
        let item = scenario
            .scene
            .items
            .iter()
            .find(|item| item.rect == slot.rect && item.style.has_plate())
            .unwrap_or_else(|| panic!("{label}: {target:?} has no plate item"));
        let expected_style = if focused == Some(target) {
            Style::ButtonHover
        } else {
            Style::ButtonIdle
        };
        check(item.style == expected_style, violations, label, || {
            format!(
                "{target:?} painted as {:?}, expected {expected_style:?}",
                item.style
            )
        });
        let (fill, border) = paint::plate_for(item.style).expect("button styles have plates");
        let (left, top, right, bottom) = cells(scale.rect(slot.rect), width, height);
        if right <= left || bottom <= top {
            push(
                violations,
                label,
                format!("{target:?} paints no pixels at {:?}", slot.rect),
            );
            continue;
        }
        let mid = (left + right) / 2;
        check(image.pixel(mid, top) == border, violations, label, || {
            format!(
                "{target:?} top edge is {:?}, expected {border:?}",
                image.pixel(mid, top)
            )
        });
        let border_px = scale.length(BORDER);
        let fill_x = left + border_px + 2;
        let fill_y = top + border_px + 2;
        if fill_x < right && fill_y < bottom {
            check(
                image.pixel(fill_x, fill_y) == fill,
                violations,
                label,
                || {
                    format!(
                        "{target:?} fill at ({fill_x}, {fill_y}) is {:?}, expected {fill:?}",
                        image.pixel(fill_x, fill_y)
                    )
                },
            );
        }
        // The painted plate stays inside the painted panel; independent
        // rounding may move an edge by one pixel.
        check(
            left + 1 >= pl && right <= pr + 1 && top + 1 >= pt && bottom <= pb + 1,
            violations,
            label,
            || {
                format!(
                    "{target:?} plate cells ({left},{top},{right},{bottom}) escape panel {panel_cells:?}"
                )
            },
        );
    }

    // Every string the display list carries has its glyphs and visible ink
    // inside its own rectangle, and still fits that rectangle horizontally
    // and vertically at this size.
    for item in &scenario.scene.items {
        let Some(text) = item.text.as_deref() else {
            continue;
        };
        let ink = paint::ink_for(item.style).expect("text styles carry ink");
        let painted = image.count(scale.rect(item.rect), ink);
        check(painted > 0, violations, label, || {
            format!("{text:?} has no {ink:?} pixels inside {:?}", item.rect)
        });
        for character in text.chars() {
            check(font::glyph(character).is_some(), violations, label, || {
                format!("{text:?} has no glyph for {character:?}")
            });
        }
        let glyph = paint::base_glyph_scale(item.style);
        let text_width = font::text_width(text, glyph) as f32;
        let text_height = font::text_height(glyph) as f32;
        // Start- and end-aligned text sits one inset from its row edges;
        // centred text is placed by width alone, so the inset does not apply.
        let needed = match item.align {
            Align::Start | Align::End => text_width + 2.0 * TEXT_INSET as f32,
            Align::Center => text_width,
        };
        check(needed <= item.rect.width + 1e-3, violations, label, || {
            format!(
                "{text:?} ({needed}px with its alignment) does not fit its {}px row",
                item.rect.width
            )
        });
        check(
            text_height <= item.rect.height + 1e-3,
            violations,
            label,
            || format!("{text:?} ({text_height}px) is taller than its row"),
        );
        if item.style == Style::Heading {
            check(
                image.count(scale.rect(item.rect), paint::ACCENT) > 0,
                violations,
                label,
                || format!("heading {text:?} has no accent rule"),
            );
        }
    }

    // A full palette scan is the expensive part of the matrix, so it runs on
    // the base viewport at every scale factor; the rest of the matrix is
    // covered by the geometric samples above.
    if scenario.case.nominal == (960, 540) {
        scan_palette(image, label, violations);
    }

    // Repainting the same scene at the same size is byte-identical, including
    // at fractional factors.
    if scenario.case.nominal == (960, 540) && scenario.case.factor != 1.0 {
        let again = paint::render_scene(&scenario.scene, width, height);
        check(again == *image, violations, label, || {
            "a second paint of the same scene is not byte-identical".to_owned()
        });
    }
}

fn scan_palette(image: &Image, label: &str, violations: &mut Vec<String>) {
    for (index, pixel) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] != 0xff {
            push(violations, label, format!("pixel {index} is translucent"));
            return;
        }
        let colour = Rgb(pixel[0], pixel[1], pixel[2]);
        if !PALETTE.contains(&colour) {
            push(
                violations,
                label,
                format!("pixel {index} has foreign colour {colour:?}"),
            );
            return;
        }
    }
}

#[test]
fn hit_testing_agrees_with_the_painted_pixels() {
    let mut violations = Vec::new();
    for case in matrix() {
        for screen in [Screen::Title, Screen::Settings] {
            let scenario = Scenario::new(case, screen);
            let label = scenario.label();
            let scale = scenario.scale();
            let (width, height) = (scenario.image.width, scenario.image.height);

            for slot in &scenario.layout.slots {
                let Some(target) = slot.target() else {
                    continue;
                };
                let (left, top, right, bottom) = cells(scale.rect(slot.rect), width, height);
                let border = scale.length(BORDER);
                let inset = border + 2;
                if left + inset >= right || top + inset >= bottom {
                    push(
                        &mut violations,
                        &label,
                        format!("{target:?} has no interior pixel"),
                    );
                    continue;
                }
                // Every sampled pixel is inside the plate fill, so a pointer
                // reported there (physical -> logical, as the host does) must
                // hit the row that painted it. Sampling near all four edges
                // checks the whole painted extent, not just its left side.
                let xs = [left + inset, (left + right) / 2, right - inset - 1];
                let ys = [top + inset, (top + bottom) / 2, bottom - inset - 1];
                for x in xs {
                    for y in ys {
                        let point = Point {
                            x: (x as f32 + 0.5) / scale.x,
                            y: (y as f32 + 0.5) / scale.y,
                        };
                        check(
                            scenario.layout.target_at(point) == Some(target),
                            &mut violations,
                            &label,
                            || {
                                format!(
                                    "painted pixel ({x}, {y}) maps to {point:?} and hits {:?}, not {target:?}",
                                    scenario.layout.target_at(point)
                                )
                            },
                        );
                    }
                }
            }

            // Gaps and panel padding are not rows.
            let first = scenario.layout.slots.first().expect("rows exist").rect;
            let last = scenario.layout.slots.last().expect("rows exist").rect;
            let mut empty = vec![
                Point {
                    x: first.center().x,
                    y: first.y - ROW_GAP * 0.5,
                },
                Point {
                    x: last.center().x,
                    y: last.bottom() + ROW_GAP * 0.5,
                },
                Point {
                    x: scenario.layout.panel.x + (first.x - scenario.layout.panel.x) * 0.5,
                    y: first.center().y,
                },
            ];
            for pair in scenario.layout.slots.windows(2) {
                empty.push(Point {
                    x: pair[0].rect.center().x,
                    y: (pair[0].rect.bottom() + pair[1].rect.y) * 0.5,
                });
            }
            for point in empty {
                check(
                    scenario.layout.target_at(point).is_none(),
                    &mut violations,
                    &label,
                    || {
                        format!(
                            "{point:?} in empty space hits {:?}",
                            scenario.layout.target_at(point)
                        )
                    },
                );
            }
        }
    }
    assert!(
        violations.is_empty(),
        "menu hit-test violations:\n{}",
        violations.join("\n")
    );
}

/// Ink span of one colour inside a painted rectangle, `(left, right)` and
/// inclusive of the last inked pixel.
fn ink_span(image: &Image, rect: Rect, ink: Rgb) -> Option<(u32, u32)> {
    let (left, top, right, bottom) = cells(rect, image.width, image.height);
    let mut span: Option<(u32, u32)> = None;
    for y in top..bottom {
        for x in left..right {
            if image.pixel(x, y) == ink {
                span = Some(match span {
                    Some((low, high)) => (low.min(x), high.max(x)),
                    None => (x, x),
                });
            }
        }
    }
    span
}

/// The settings screen at `size`, with the Field of View row focused and its
/// value stepped to `fov` by keyboard alone.
fn settings_with_fov(size: Size, fov: u16) -> Menu {
    let mut menu = Menu::new(size);
    for key in [Key::Down, Key::Enter, Key::Down] {
        assert_eq!(menu.handle(InputEvent::Key { key, pressed: true }), None);
    }
    let delta = i32::from(fov) - i32::from(Options::default().field_of_view);
    let key = if delta >= 0 { Key::Right } else { Key::Left };
    for _ in 0..delta.unsigned_abs() / u32::from(Options::FOV_STEP) {
        // Every step reports the new options to the host.
        assert!(
            menu.handle(InputEvent::Key { key, pressed: true })
                .is_some()
        );
    }
    assert_eq!(menu.screen(), Screen::Settings);
    assert_eq!(menu.options().field_of_view, fov, "field of view stepping");
    menu
}

/// A settings row carries its label and its value as two items over one
/// rectangle. Paint gives the label its own box, so the label's ink must stop a
/// gutter short of the value's ink whatever the viewport, the scale factor or
/// the value's width.
///
/// Before that fix the label ran into the value on the squeezed 296-logical-px
/// column (360x640 portrait): 21 px of overlap at 125% and 43 px at 150% with
/// the default field of view, and 14 px at 100% with a value of 110.
#[test]
fn label_ink_never_reaches_the_value_ink_in_a_squeezed_row() {
    let mut violations = Vec::new();
    let mut checked = 0;
    for case in matrix() {
        // Only the narrow viewports squeeze the row, so the whole value range is
        // swept there; the rest only needs the widest value.
        let squeezed = matches!(
            case.nominal,
            (360, 640) | (464, 264) | (480, 270) | (640, 240)
        );
        let fovs: &[u16] = if squeezed {
            &[Options::MIN_FOV, 70, 100, Options::MAX_FOV]
        } else {
            &[Options::MAX_FOV]
        };
        for &fov in fovs {
            let label = format!("{:?} fov {fov} {}", Screen::Settings, case.label());
            if case.physical.0 == 0 || case.physical.1 == 0 {
                continue;
            }
            let menu = settings_with_fov(case.logical, fov);
            let layout = menu.layout();
            let scene = menu.scene();
            let image = paint::render_scene(&scene, case.physical.0, case.physical.1);
            let scale = PaintScale::new(&scene, image.width, image.height);
            let gutter = i64::from(scale.length(LABEL_VALUE_GUTTER));
            for id in [OptionId::Fullscreen, OptionId::FieldOfView] {
                let row = layout
                    .rect_of(Target::Option(id))
                    .expect("both option rows are laid out");
                let painted = scale.rect(row);
                let Some((label_left, label_right)) = ink_span(&image, painted, LABEL_INK) else {
                    push(&mut violations, &label, format!("{id:?} label has no ink"));
                    continue;
                };
                let Some((value_left, value_right)) = ink_span(&image, painted, VALUE_INK) else {
                    push(&mut violations, &label, format!("{id:?} value has no ink"));
                    continue;
                };
                checked += 1;
                check(
                    i64::from(value_left) - i64::from(label_right) >= gutter - 1,
                    &mut violations,
                    &label,
                    || {
                        format!(
                            "{id:?}: label ink [{label_left}, {label_right}] is {} px from value ink [{value_left}, {value_right}]; rows start at {:.1}, gutter {gutter}",
                            i64::from(value_left) - i64::from(label_right),
                            painted.x
                        )
                    },
                );
            }
        }
    }
    assert!(checked > 100, "only {checked} rows were measured");
    assert!(
        violations.is_empty(),
        "label/value ink violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn resize_reaches_the_same_geometry_as_fresh_construction() {
    for case in matrix() {
        let mut menu = Menu::new(Size {
            width: case.nominal.0 as f32,
            height: case.nominal.1 as f32,
        });
        assert_eq!(
            menu.handle(InputEvent::Resize {
                width: case.logical.width,
                height: case.logical.height,
            }),
            None
        );
        let fresh = Menu::new(case.logical);
        assert_eq!(menu.layout(), fresh.layout(), "{}", case.label());
        assert_eq!(menu.scene(), fresh.scene(), "{}", case.label());
    }
}
