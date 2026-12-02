use {crate::events::Dataset, std::collections::BTreeMap, thiserror::Error};

pub(crate) struct Composition {
    pub(crate) title: String,
    pub(crate) strand: Vec<Entry>,
    pub(crate) places: Vec<Place>,
}

pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) date: String,
    pub(crate) time: f64,
    pub(crate) place: Option<Place>,
    pub(crate) emphasis: Emphasis,
}

#[derive(Clone)]
pub(crate) struct Place {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) latitude: f64,
    pub(crate) longitude: f64,
    pub(crate) emphasis: Emphasis,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Emphasis {
    Normal,
    Selected,
}

#[derive(Debug, Error)]
pub(crate) enum ComposeError {
    #[error("Unknown event: {0}")]
    UnknownEvent(String),
}

pub(crate) fn build(
    dataset: &Dataset,
    selected: Option<&str>,
) -> Result<Composition, ComposeError> {
    let selected_event = selected
        .map(|id| {
            dataset
                .events
                .iter()
                .find(|event| event.id == id)
                .ok_or_else(|| ComposeError::UnknownEvent(id.into()))
        })
        .transpose()?;
    let selected_place = selected_event.and_then(|event| event.place.as_ref());
    let mut places = BTreeMap::new();
    let mut strand: Vec<_> = dataset
        .events
        .iter()
        .map(|event| {
            let place = event.place.as_ref().map(|place| Place {
                id: place.id.clone(),
                label: place.name.clone(),
                latitude: place.latitude,
                longitude: place.longitude,
                emphasis: if selected_place.is_some_and(|p| p.id == place.id) {
                    Emphasis::Selected
                } else {
                    Emphasis::Normal
                },
            });
            if let Some(place) = &place {
                places
                    .entry(place.id.clone())
                    .or_insert_with(|| place.clone());
            }
            Entry {
                id: event.id.clone(),
                label: event.title.clone(),
                date: event.date.label.clone(),
                time: event.date.value,
                place,
                emphasis: if selected == Some(event.id.as_str()) {
                    Emphasis::Selected
                } else {
                    Emphasis::Normal
                },
            }
        })
        .collect();
    strand.sort_by(|a, b| a.time.total_cmp(&b.time).then_with(|| a.id.cmp(&b.id)));

    Ok(Composition {
        title: dataset.title.clone(),
        strand,
        places: places.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_events_and_places() {
        let mut data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        data.events.reverse();
        let composition = build(&data, None).unwrap();
        assert_eq!(composition.title, data.title);
        assert_eq!(composition.strand.len(), 18);
        assert!(
            composition
                .strand
                .windows(2)
                .all(|pair| pair[0].time <= pair[1].time)
        );
        assert_eq!(composition.places.len(), 9);
        assert!(
            composition
                .places
                .windows(2)
                .all(|pair| pair[0].id < pair[1].id)
        );
        assert!(
            composition
                .strand
                .iter()
                .any(|entry| entry.id == "einstein-nobel" && entry.place.is_none())
        );
    }

    #[test]
    fn selects_events_and_places() {
        let data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        let composition = build(&data, Some("einstein-miracle-year")).unwrap();
        assert!(
            composition
                .places
                .iter()
                .any(|place| place.id == "bern" && place.emphasis == Emphasis::Selected)
        );
        assert_eq!(
            composition
                .strand
                .iter()
                .filter(|entry| entry.emphasis == Emphasis::Selected)
                .count(),
            1
        );
        assert!(composition.strand.iter().any(
            |entry| entry.id == "einstein-miracle-year" && entry.emphasis == Emphasis::Selected
        ));
        let composition = build(&data, Some("einstein-nobel")).unwrap();
        assert!(
            composition
                .places
                .iter()
                .all(|place| place.emphasis == Emphasis::Normal)
        );
        assert!(matches!(
            build(&data, Some("missing")),
            Err(ComposeError::UnknownEvent(_))
        ));
    }

    #[test]
    fn keeps_unlocated_events() {
        let mut data = Dataset::parse(include_bytes!("../data/einstein.json")).unwrap();
        data.events.retain(|event| event.place.is_none());
        let composition = build(&data, None).unwrap();
        assert!(composition.places.is_empty());
        assert_eq!(composition.strand.len(), 1);
    }
}
