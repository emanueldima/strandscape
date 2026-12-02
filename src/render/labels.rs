use {glam::Vec2, std::collections::HashSet};

// A label's name and its bounds on screen, in CSS pixels.
pub(super) struct LabelBox<'a> {
    pub(super) name: &'a str,
    // Lower is more important.
    pub(super) rank: u32,
    pub(super) min: Vec2,
    pub(super) max: Vec2,
}

// Choose labels to show, most important first, skipping repeated names and overlaps.
// Returns their indices; equal ranks keep their order, so choices stay stable between frames.
pub(super) fn select(labels: &[LabelBox]) -> Vec<usize> {
    let mut order: Vec<_> = (0..labels.len()).collect();
    order.sort_by_key(|&index| labels[index].rank);

    let mut names = HashSet::new();
    let mut shown: Vec<usize> = Vec::new();
    for index in order {
        let label = &labels[index];
        let overlaps = shown.iter().any(|&other| {
            let other = &labels[other];
            label.min.cmplt(other.max + GAP).all() && other.min.cmplt(label.max + GAP).all()
        });
        if !overlaps && names.insert(label.name) {
            shown.push(index);
        }
    }
    shown
}

const GAP: Vec2 = Vec2::splat(4.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn important_labels_win() {
        let label = |name, rank, x: f32| LabelBox {
            name,
            rank,
            min: Vec2::new(x, 0.0),
            max: Vec2::new(x + 50.0, 10.0),
        };
        let labels = [
            label("Thun", 20, 30.0),
            label("Bern", 10, 0.0),
            // Clear of Bern, and of Thun, which is not shown.
            label("Olten", 25, 60.0),
            label("Too close", 26, 112.0),
            // A lake crossing tiles is named in each.
            label("Lake", 12, 300.0),
            label("Lake", 12, 500.0),
        ];
        assert_eq!(select(&labels), [1, 4, 2]);
        assert!(select(&[]).is_empty());
    }
}
