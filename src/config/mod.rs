mod theme;

use {serde::Deserialize, thiserror::Error};

pub(crate) use theme::Kind;

pub(crate) struct Config {
    pub(crate) layout: Layout,
    pub(crate) theme: theme::Theme,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layout {
    pub(crate) map: Map,
    pub(crate) events: Events,
    pub(crate) text: Text,
    pub(crate) timeline: Timeline,
    pub(crate) line_width: f32,
    pub(crate) selected_scale: f32,
    pub(crate) field_of_view: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Map {
    pub(crate) width: f64,
    pub(crate) depth: f64,
    pub(crate) margin: f64,
    pub(crate) min_margin: f64,
    pub(crate) marker_size: f32,
    pub(crate) terrain: Terrain,
    pub(crate) grid: Grid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Terrain {
    // Light slopes as if this many times steeper; true ones (1.0) are too gentle to see on a
    // world map. Lower values soften mountains. Drawn heights stay true.
    pub(crate) slope_exaggeration: SlopeExaggeration,
    // Points toward the light: east, north, up. Only its direction matters.
    pub(crate) light: [f32; 3],
    // Brightness of land in full shadow, from 0 to 1; land facing the light has 1.
    pub(crate) ambient: f32,
}

// Values for the coarsest and finest tiles; zooms between them are interpolated.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SlopeExaggeration {
    pub(crate) min_zoom: f32,
    pub(crate) max_zoom: f32,
}

// Longitude/latitude lines over the map.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grid {
    // Divides 90, so lines fall on the equator, the poles, and the prime meridian.
    pub(crate) step_degrees: usize,
    pub(crate) opacity: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Events {
    pub(crate) height_base: f32,
    pub(crate) height_span: f32,
    pub(crate) radius: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Text {
    pub(crate) size: f32,
    pub(crate) scale: f32,
    pub(crate) label_gap: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Timeline {
    pub(crate) margin: f32,
    pub(crate) line_height: f32,
    pub(crate) dot_radius: f32,
    pub(crate) min_gap: f32,
    pub(crate) height: f32,
    pub(crate) label_size: f32,
    pub(crate) label_limit: usize,
    pub(crate) label_room: f32,
    pub(crate) line_width: f32,
    pub(crate) label_angle: f32,
}

#[derive(Debug, Error)]
pub(crate) enum ConfigError {
    #[error("Invalid configuration: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Theme(#[from] theme::ThemeError),
    #[error("Invalid configuration: {0}")]
    Layout(&'static str),
}

// Validate the JSON gathered by web/app.js and pick the theme for `kind`.
pub(crate) fn load(json: &str, kind: Kind) -> Result<Config, ConfigError> {
    let file: File = serde_json::from_str(json)?;
    let layout = &file.layout;
    // Reject values that would make projection, spacing, or hit areas invalid.
    for (name, value) in [
        ("map.width", layout.map.width),
        ("map.depth", layout.map.depth),
        ("map.min_margin", layout.map.min_margin),
        ("map.marker_size", f64::from(layout.map.marker_size)),
        (
            "map.terrain.slope_exaggeration.min_zoom",
            f64::from(layout.map.terrain.slope_exaggeration.min_zoom),
        ),
        (
            "map.terrain.slope_exaggeration.max_zoom",
            f64::from(layout.map.terrain.slope_exaggeration.max_zoom),
        ),
        ("events.radius", f64::from(layout.events.radius)),
        ("text.size", f64::from(layout.text.size)),
        ("text.scale", f64::from(layout.text.scale)),
        (
            "timeline.line_height",
            f64::from(layout.timeline.line_height),
        ),
        ("timeline.dot_radius", f64::from(layout.timeline.dot_radius)),
        ("timeline.min_gap", f64::from(layout.timeline.min_gap)),
        ("timeline.height", f64::from(layout.timeline.height)),
        ("timeline.label_size", f64::from(layout.timeline.label_size)),
        ("timeline.line_width", f64::from(layout.timeline.line_width)),
        ("line_width", f64::from(layout.line_width)),
        ("selected_scale", f64::from(layout.selected_scale)),
    ] {
        if !value.is_finite() || value <= 0.0 {
            return Err(ConfigError::Layout(name));
        }
    }
    for (name, value) in [
        ("map.margin", layout.map.margin),
        ("events.height_base", f64::from(layout.events.height_base)),
        ("events.height_span", f64::from(layout.events.height_span)),
        ("text.label_gap", f64::from(layout.text.label_gap)),
        ("timeline.margin", f64::from(layout.timeline.margin)),
        ("timeline.label_room", f64::from(layout.timeline.label_room)),
    ] {
        if !value.is_finite() || value < 0.0 {
            return Err(ConfigError::Layout(name));
        }
    }
    if layout.timeline.label_limit == 0 {
        return Err(ConfigError::Layout("timeline.label_limit"));
    }
    let terrain = &layout.map.terrain;
    if !terrain.light.iter().all(|axis| axis.is_finite()) || terrain.light[2] <= 0.0 {
        return Err(ConfigError::Layout("map.terrain.light"));
    }
    let grid = &layout.map.grid;
    if grid.step_degrees == 0 || !90_usize.is_multiple_of(grid.step_degrees) {
        return Err(ConfigError::Layout("map.grid.step_degrees"));
    }
    for (name, value) in [
        ("map.terrain.ambient", terrain.ambient),
        ("map.grid.opacity", grid.opacity),
    ] {
        if !(0.0..=1.0).contains(&value) {
            return Err(ConfigError::Layout(name));
        }
    }
    if !layout.field_of_view.is_finite()
        || layout.field_of_view <= 0.0
        || layout.field_of_view >= 180.0
    {
        return Err(ConfigError::Layout("field_of_view"));
    }
    if !layout.timeline.label_angle.is_finite()
        || !(0.0..=90.0).contains(&layout.timeline.label_angle)
    {
        return Err(ConfigError::Layout("timeline.label_angle"));
    }

    // Check both themes now, so switching cannot fail later.
    let Themes { dark, light } = file.themes;
    dark.check(Kind::Dark)?;
    light.check(Kind::Light)?;
    Ok(Config {
        theme: match kind {
            Kind::Dark => dark,
            Kind::Light => light,
        },
        layout: file.layout,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    layout: Layout,
    themes: Themes,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Themes {
    dark: theme::Theme,
    light: theme::Theme,
}

// Fixed settings for tests, so tuning web/config/ cannot break them.
#[cfg(test)]
pub(crate) fn fixture(kind: Kind) -> Config {
    load(FIXTURE, kind).unwrap()
}

#[cfg(test)]
const FIXTURE: &str = include_str!("fixture.json");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_both_themes() {
        for kind in [Kind::Dark, Kind::Light] {
            let settings = fixture(kind);
            assert_eq!(settings.theme.kind, kind);
            assert!(
                settings
                    .theme
                    .colors
                    .background
                    .linear
                    .iter()
                    .all(|channel| (0.0..=1.0).contains(channel))
            );
            assert!(settings.theme.page_css().contains(match kind {
                Kind::Dark => "color-scheme:dark",
                Kind::Light => "color-scheme:light",
            }));
        }
    }

    #[test]
    fn accepts_shipped_files() {
        let read = |path: &std::path::Path| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
        };
        let folder = std::path::Path::new("web/config");
        let config = read(&folder.join("config.json"));
        let theme = |name: &serde_json::Value| {
            read(&folder.join(format!("{}.json", name.as_str().unwrap())))
        };
        let names = &config["default_themes"];
        let original = serde_json::json!({
            "layout": config["layout"],
            "themes": { "dark": theme(&names["dark"]), "light": theme(&names["light"]) },
        });
        load(&original.to_string(), Kind::Dark).unwrap();

        // Themes that are not in use must work too.
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|kind| kind != "json") || path.ends_with("config.json") {
                continue;
            }
            let theme = read(&path);
            let mut file = original.clone();
            file["themes"][theme["kind"].as_str().unwrap()] = theme.clone();
            let result = load(&file.to_string(), Kind::Dark);
            assert!(result.is_ok(), "{path:?}: {:?}", result.err());
        }
    }

    #[test]
    fn validates_layout_and_themes() {
        let original: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        for (field, value) in [
            ("line_width", serde_json::json!(0)),
            ("field_of_view", serde_json::json!(180)),
        ] {
            let mut file = original.clone();
            file["layout"][field] = value;
            assert!(matches!(
                load(&file.to_string(), Kind::Dark),
                Err(ConfigError::Layout(_))
            ));
        }
        for (section, field, value) in [
            (
                "terrain",
                "slope_exaggeration",
                serde_json::json!({ "min_zoom": 0, "max_zoom": 10 }),
            ),
            (
                "terrain",
                "slope_exaggeration",
                serde_json::json!({ "min_zoom": 10, "max_zoom": 0 }),
            ),
            ("terrain", "light", serde_json::json!([-1, 1, 0])),
            ("terrain", "ambient", serde_json::json!(1.1)),
            ("grid", "step_degrees", serde_json::json!(0)),
            ("grid", "step_degrees", serde_json::json!(40)),
            ("grid", "opacity", serde_json::json!(1.1)),
        ] {
            let mut file = original.clone();
            file["layout"]["map"][section][field] = value;
            assert!(matches!(
                load(&file.to_string(), Kind::Dark),
                Err(ConfigError::Layout(_))
            ));
        }

        // Both themes are checked, whichever is in use.
        let mut file = original.clone();
        file["themes"]["dark"] = original["themes"]["light"].clone();
        assert!(matches!(
            load(&file.to_string(), Kind::Light),
            Err(ConfigError::Theme(theme::ThemeError::WrongKind(Kind::Dark)))
        ));
    }
}
