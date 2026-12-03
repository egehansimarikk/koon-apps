use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Theme, mouse};

use crate::theme::{self, with_alpha};

/// Data for a small filled line chart.
#[derive(Debug, Clone)]
struct Sparkline {
    values: Vec<f32>,
    max: f32,
    capacity: usize,
    /// `None` = the theme's accent.
    color: Option<Color>,
}

impl<M> canvas::Program<M> for Sparkline {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let tokens = theme::tokens(theme);
        let color = self.color.unwrap_or(tokens.accent);
        let (w, h) = (bounds.width, bounds.height);

        // Baseline grid line.
        frame.stroke(
            &Path::line(Point::new(0.0, h - 0.5), Point::new(w, h - 0.5)),
            Stroke::default().with_color(tokens.border).with_width(1.0),
        );

        if self.values.len() >= 2 && self.max > 0.0 {
            let slots = self.capacity.max(self.values.len()).saturating_sub(1).max(1) as f32;
            let offset = self.capacity.saturating_sub(self.values.len()) as f32;
            let point = |i: usize, v: f32| {
                let x = (offset + i as f32) / slots * w;
                let y = h - (v / self.max).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
                Point::new(x, y)
            };

            let line = Path::new(|b| {
                for (i, &v) in self.values.iter().enumerate() {
                    if i == 0 { b.move_to(point(i, v)) } else { b.line_to(point(i, v)) }
                }
            });
            let area = Path::new(|b| {
                let first = point(0, self.values[0]);
                b.move_to(Point::new(first.x, h));
                for (i, &v) in self.values.iter().enumerate() {
                    b.line_to(point(i, v));
                }
                b.line_to(Point::new(point(self.values.len() - 1, 0.0).x, h));
                b.close();
            });

            frame.fill(&area, with_alpha(color, 0.12));
            frame.stroke(&line, Stroke::default().with_color(color).with_width(1.5));
        }

        vec![frame.into_geometry()]
    }
}

/// A compact history chart drawn in `color`, or the theme's accent for `None`. `capacity` is the number of samples the full
/// width represents, so the line grows in from the right as data arrives.
pub fn sparkline<'a, M: 'a>(
    values: impl IntoIterator<Item = f32>,
    max: f32,
    capacity: usize,
    color: impl Into<Option<Color>>,
) -> Element<'a, M> {
    let color = color.into();
    canvas::Canvas::new(Sparkline { values: values.into_iter().collect(), max, capacity, color })
        .width(Length::Fill)
        .height(Length::Fixed(44.0))
        .into()
}
