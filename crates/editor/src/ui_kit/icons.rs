//! Original line glyphs on the approved 16-unit grid. No SVG loader or icon font.
use eframe::egui::{self, Color32, Stroke, Vec2};

use super::tokens::{
    ICON_COMPONENT, ICON_FOLDER, ICON_MODULE, ICON_OBJECT, ICON_SIZE, ICON_STROKE, ICON_VIEWBOX,
};

#[derive(Clone, Copy, Debug)]
pub enum Icon {
    Play,
    Pause,
    Stop,
    Restart,
    Save,
    Move,
    Rotate,
    Scale,
    Frame,
    Snap,
    World,
    Local,
    Settings,
    Folder,
    Plus,
    Back,
    Copy,
    More,
    Object,
    Module,
    Component,
    Grid,
    List,
    #[allow(
        dead_code,
        reason = "Approved glyph; compact shell adoption is a later step."
    )]
    Menu,
    #[allow(
        dead_code,
        reason = "Approved glyph; later panels choose the overflow orientation."
    )]
    MoreHorizontal,
    ChevronDown,
    ChevronRight,
}

impl Icon {
    pub fn type_color(self) -> Option<Color32> {
        match self {
            Self::Object => Some(ICON_OBJECT),
            Self::Folder => Some(ICON_FOLDER),
            Self::Module => Some(ICON_MODULE),
            Self::Component => Some(ICON_COMPONENT),
            _ => None,
        }
    }
}

pub fn paint_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, color: Color32) {
    paint_icon_sized(painter, rect, icon, color, ICON_SIZE);
}

/// Explicit larger glyphs retain the same vector grid and caller-owned hit area.
pub fn paint_icon_sized(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: Icon,
    color: Color32,
    glyph_size: f32,
) {
    let available = rect.width().min(rect.height()).max(0.);
    let size = glyph_size.clamp(0., available);
    let scale = size / ICON_VIEWBOX;
    let origin = rect.center() - Vec2::splat(size * 0.5);
    let point = |x: f32, y: f32| origin + Vec2::new(x, y) * scale;
    let stroke = Stroke::new(ICON_STROKE * scale, color);
    let line = |coords: &[[f32; 2]]| {
        painter.add(egui::Shape::line(
            coords.iter().map(|p| point(p[0], p[1])).collect(),
            stroke,
        ));
    };
    let square = |x: f32, y: f32, width: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_max(point(x, y), point(x + width, y + width)),
            scale,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let arc = |radius: f32, end: f32| {
        painter.add(egui::Shape::line(
            (0..=24)
                .map(|i| {
                    let angle = end * i as f32 / 24.;
                    point(8. + radius * angle.cos(), 8. + radius * angle.sin())
                })
                .collect(),
            stroke,
        ));
    };
    match icon {
        Icon::Play => line(&[[4.5, 2.8], [13., 8.], [4.5, 13.2], [4.5, 2.8]]),
        Icon::Pause => {
            line(&[[5., 3.], [5., 13.]]);
            line(&[[11., 3.], [11., 13.]]);
        }
        Icon::Stop => square(3.5, 3.5, 9.),
        Icon::Save => {
            line(&[
                [2., 2.],
                [11., 2.],
                [14., 5.],
                [14., 14.],
                [2., 14.],
                [2., 2.],
            ]);
            line(&[[5., 2.], [5., 7.], [11., 7.], [11., 2.]]);
            line(&[[5., 14.], [5., 10.], [11., 10.], [11., 14.]]);
        }
        Icon::Restart => {
            arc(5., 5.48);
            line(&[[13., 2.5], [13., 5.5], [10., 5.5]]);
        }
        Icon::Rotate => {
            arc(5.2, std::f32::consts::PI * 1.5);
            line(&[[8., 0.8], [10.2, 2.8], [8., 4.8]]);
        }
        Icon::Move => {
            line(&[[8., 1.8], [8., 14.2]]);
            line(&[[1.8, 8.], [14.2, 8.]]);
            for (x, y, dx, dy) in [(8., 1.8, 1., 1.), (8., 14.2, 1., -1.)] {
                line(&[
                    [x - 1.7 * dx, y + 1.7 * dy],
                    [x, y],
                    [x + 1.7 * dx, y + 1.7 * dy],
                ]);
            }
            for (x, dx) in [(1.8, 1.), (14.2, -1.)] {
                line(&[[x + 1.7 * dx, 6.3], [x, 8.], [x + 1.7 * dx, 9.7]]);
            }
        }
        Icon::Scale => {
            line(&[[3., 13.], [13., 3.], [8.5, 3.]]);
            line(&[[13., 3.], [13., 7.5]]);
            line(&[[7.5, 13.], [3., 13.], [3., 8.5]]);
        }
        Icon::Frame => {
            for (x, y, dx, dy) in [
                (2., 2., 1., 1.),
                (14., 2., -1., 1.),
                (2., 14., 1., -1.),
                (14., 14., -1., -1.),
            ] {
                line(&[[x + 4. * dx, y], [x, y], [x, y + 4. * dy]]);
            }
        }
        Icon::Snap => line(&[
            [3., 2.],
            [3., 9.],
            [5., 13.],
            [11., 13.],
            [13., 9.],
            [13., 2.],
            [10., 2.],
            [10., 8.],
            [8., 10.],
            [6., 8.],
            [6., 2.],
            [3., 2.],
        ]),
        Icon::World => {
            painter.circle_stroke(point(8., 8.), 6.3 * scale, stroke);
            line(&[[2., 8.], [14., 8.]]);
            line(&[[8., 1.7], [5.3, 4.7], [4.7, 8.], [5.3, 11.3], [8., 14.3]]);
            line(&[[8., 1.7], [10.7, 4.7], [11.3, 8.], [10.7, 11.3], [8., 14.3]]);
        }
        Icon::Object | Icon::Local => {
            line(&[
                [8., 1.8],
                [13.5, 4.9],
                [13.5, 11.1],
                [8., 14.2],
                [2.5, 11.1],
                [2.5, 4.9],
                [8., 1.8],
            ]);
            line(&[[2.5, 4.9], [8., 8.], [13.5, 4.9]]);
            line(&[[8., 8.], [8., 14.2]]);
        }
        Icon::Settings => {
            for (y, knob) in [(3.3, 5.3), (8., 10.7), (12.7, 5.3)] {
                line(&[[2., y], [knob - 2., y]]);
                line(&[[knob + 2., y], [14., y]]);
                square(knob - 1.3, y - 1.3, 2.6);
            }
        }
        Icon::Folder => line(&[
            [1.8, 4.2],
            [1.8, 3.],
            [6., 3.],
            [7.5, 4.7],
            [13., 4.7],
            [14.2, 5.9],
            [14.2, 11.8],
            [13., 13.],
            [3., 13.],
            [1.8, 11.8],
            [1.8, 4.2],
        ]),
        Icon::Plus => {
            line(&[[8., 3.], [8., 13.]]);
            line(&[[3., 8.], [13., 8.]]);
        }
        Icon::Back => line(&[[10., 3.], [5., 8.], [10., 13.]]),
        Icon::Copy => {
            square(4.7, 4.7, 9.3);
            line(&[[11.3, 2.], [2., 2.], [2., 11.3]]);
        }
        Icon::Module => {
            line(&[
                [8., 1.6],
                [13.4, 4.7],
                [13.4, 11.3],
                [8., 14.4],
                [2.6, 11.3],
                [2.6, 4.7],
                [8., 1.6],
            ]);
            painter.circle_stroke(point(8., 8.), 2. * scale, stroke);
        }
        Icon::Component | Icon::Grid => {
            for x in [2.5, 9.] {
                for y in [2.5, 9.] {
                    square(x, y, 4.5);
                }
            }
        }
        Icon::List => {
            for y in [4., 8., 12.] {
                line(&[[5.5, y], [13.5, y]]);
                painter.circle_filled(point(2.5, y), ICON_STROKE * scale * 0.5, color);
            }
        }
        Icon::Menu => {
            for y in [4.5, 8., 11.5] {
                line(&[[2.5, y], [13.5, y]]);
            }
        }
        Icon::More | Icon::MoreHorizontal => {
            for offset in [3.5, 8., 12.5] {
                let center = if matches!(icon, Icon::More) {
                    point(8., offset)
                } else {
                    point(offset, 8.)
                };
                painter.circle_filled(center, scale, color);
            }
        }
        Icon::ChevronDown => line(&[[4., 6.], [8., 10.], [12., 6.]]),
        Icon::ChevronRight => line(&[[6., 4.], [10., 8.], [6., 12.]]),
    }
}
