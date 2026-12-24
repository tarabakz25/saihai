//! Where the cards are, and how the canvas is looked at. Everything here is
//! in canvas units; one unit is a pixel at 100%.

use std::collections::HashMap;

pub type Place = [f32; 2];
/// Cards the person has put somewhere, by channel or task id.
pub type Places = HashMap<String, Place>;

pub const MAIN: [f32; 2] = [340., 88.];
pub const TASK: [f32; 2] = [300., 144.];

/// The first channel's card, and the way from one channel to the next.
const START: Place = [40., 76.];
const COLUMN: f32 = 384.;
/// The first task below its main agent, and the way from one to the next.
const BELOW: Place = [40., 116.];
const ROW: f32 = 160.;

/// Main agents side by side, each with its tasks below. A task nobody moved
/// stays with its main agent.
pub fn arrange<'a>(
    channels: &[(&'a str, Vec<&'a str>)],
    moved: &Places,
) -> HashMap<&'a str, Place> {
    let mut places = HashMap::new();
    for (column, (channel, tasks)) in channels.iter().enumerate() {
        let home = [START[0] + COLUMN * column as f32, START[1]];
        let main = moved.get(*channel).copied().unwrap_or(home);
        places.insert(*channel, main);
        for (row, task) in tasks.iter().enumerate() {
            let home = [main[0] + BELOW[0], main[1] + BELOW[1] + ROW * row as f32];
            places.insert(*task, moved.get(*task).copied().unwrap_or(home));
        }
    }
    places
}

/// The line from a main agent to one of its tasks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    /// Down from the card's lower left, round a corner, into the task's side.
    Corner { from: Place, to: Place },
    /// From middle to middle, where a corner would not fit.
    Straight { from: Place, to: Place },
}

pub const BEND: f32 = 10.;

pub fn edge(main: Place, task: Place) -> Edge {
    let from = [main[0] + 20., main[1] + MAIN[1]];
    let to = [task[0], task[1] + TASK[1] / 2.];
    if to[0] > from[0] + BEND + 2. && to[1] > from[1] + BEND + 2. {
        return Edge::Corner { from, to };
    }
    let middle = |place: Place, size: [f32; 2]| [place[0] + size[0] / 2., place[1] + size[1] / 2.];
    Edge::Straight {
        from: middle(main, MAIN),
        to: middle(task, TASK),
    }
}

/// How the canvas is looked at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub zoom: f32,
    /// Where the canvas's corner is drawn, in pixels.
    pub pan: Place,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.,
            pan: [0., 0.],
        }
    }
}

impl View {
    /// Zooms, keeping what is at `point` where it is.
    pub fn zoom_to(&mut self, zoom: f32, point: Place) {
        let zoom = zoom.clamp(0.5, 1.5);
        for (pan, point) in self.pan.iter_mut().zip(point) {
            *pan = point - (point - *pan) * zoom / self.zoom;
        }
        self.zoom = zoom;
    }

    /// The next tenth up or down, as the buttons go.
    pub fn step(&self, by: f32) -> f32 {
        ((self.zoom + by) * 10.).round() / 10.
    }

    pub fn shift(&mut self, by: Place) {
        self.pan = [self.pan[0] + by[0], self.pan[1] + by[1]];
    }
}

/// The saved places of cards that still exist.
pub fn save(places: &Places, exists: impl Fn(&str) -> bool) -> String {
    let kept: HashMap<_, _> = places.iter().filter(|(id, _)| exists(id)).collect();
    serde_json::to_string(&kept).unwrap_or_default()
}

pub fn load(saved: Option<&str>) -> Places {
    saved
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_up_as_designed() {
        let places = arrange(
            &[("a", vec!["a1", "a2"]), ("b", vec!["b1"])],
            &Places::new(),
        );
        let expected = [
            ("a", [40., 76.]),
            ("a1", [80., 192.]),
            ("a2", [80., 352.]),
            ("b", [424., 76.]),
            ("b1", [464., 192.]),
        ];
        assert_eq!(places, HashMap::from(expected));
    }

    #[test]
    fn tasks_follow_their_main_agent_until_moved() {
        let moved = Places::from([("a".into(), [100., 200.]), ("a2".into(), [5., 6.])]);
        let places = arrange(&[("a", vec!["a1", "a2"])], &moved);
        assert_eq!(places["a1"], [140., 316.]);
        assert_eq!(places["a2"], [5., 6.]);
    }

    #[test]
    fn turns_a_corner_only_where_it_fits() {
        assert_eq!(
            edge([40., 76.], [80., 192.]),
            Edge::Corner {
                from: [60., 164.],
                to: [80., 264.]
            }
        );
        assert_eq!(
            edge([40., 76.], [40., 0.]),
            Edge::Straight {
                from: [210., 120.],
                to: [190., 72.]
            }
        );
    }

    #[test]
    fn zooms_around_a_point_within_limits() {
        let mut view = View {
            zoom: 1.,
            pan: [10., 20.],
        };
        view.zoom_to(1.5, [110., 20.]);
        assert_eq!(
            view,
            View {
                zoom: 1.5,
                pan: [-40., 20.]
            }
        );
        view.zoom_to(9., [0., 0.]);
        assert_eq!(view.zoom, 1.5);
        assert_eq!(
            View {
                zoom: 1.04,
                ..View::default()
            }
            .step(-0.1),
            0.9
        );
    }

    #[test]
    fn saves_what_exists_and_survives_nonsense() {
        let places = Places::from([("a".into(), [1., 2.]), ("gone".into(), [3., 4.])]);
        let saved = save(&places, |id| id == "a");
        assert_eq!(load(Some(&saved)), Places::from([("a".into(), [1., 2.])]));
        assert!(load(Some("{oops")).is_empty());
        assert!(load(None).is_empty());
    }
}
