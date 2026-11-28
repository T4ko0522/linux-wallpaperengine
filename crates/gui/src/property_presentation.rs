use serde_json::Value;
use std::{collections::HashMap, fs::File, io::Read, path::Path};
use wallpaperengine_protocol::{MAX_BODY_BYTES, PropertyConstraints, PropertyDefinition};

const PROPERTY_LOCALE: &str = "en-us";

pub(crate) type Translations = HashMap<String, String>;

#[derive(Default)]
pub(crate) struct PropertyPresentation {
    positions: HashMap<String, (Option<i64>, Option<i64>)>,
    translations: Translations,
}

impl PropertyPresentation {
    pub(crate) fn from_project(project: &Value) -> Self {
        let general = &project["general"];
        let positions = general["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, metadata)| {
                let order = metadata["order"].as_i64();
                let index = metadata["index"].as_i64();
                (order.is_some() || index.is_some()).then(|| (name.clone(), (order, index)))
            })
            .collect();
        Self {
            positions,
            translations: read_translations(&general["localization"][PROPERTY_LOCALE]),
        }
    }

    pub(crate) fn apply(&self, properties: &mut [PropertyDefinition], application: &Translations) {
        properties.sort_by_cached_key(|property| {
            let (order, index) = self
                .positions
                .get(property.name.as_str())
                .copied()
                .unwrap_or_default();
            (order.is_none(), order, index.is_none(), index)
        });
        for property in properties {
            self.translate(&mut property.label, application);
            if let PropertyConstraints::Combo { options } = &mut property.constraints {
                for option in options {
                    self.translate(&mut option.label, application);
                }
            }
        }
    }

    fn translate(&self, label: &mut String, application: &Translations) {
        if label.starts_with("ui_")
            && let Some(translation) = self
                .translations
                .get(label)
                .or_else(|| application.get(label))
        {
            label.clone_from(translation);
        }
    }
}

fn read_translations(value: &Value) -> Translations {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, label)| {
            let label = label.as_str()?;
            (!label.trim().is_empty() && key.starts_with("ui_"))
                .then(|| (key.clone(), label.into()))
        })
        .collect()
}

pub(crate) fn application_translations(app_directory: &Path) -> Translations {
    let path = app_directory
        .join("locale")
        .join(format!("ui_{PROPERTY_LOCALE}.json"));
    let Ok(file) = File::open(path) else {
        return Translations::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > MAX_BODY_BYTES
    {
        return Translations::new();
    }
    serde_json::from_slice(&bytes)
        .map_or_else(|_| Translations::new(), |value| read_translations(&value))
}

#[cfg(test)]
mod tests {
    use super::PropertyPresentation;
    use serde_json::json;
    use wallpaperengine_protocol::{
        ComboOption, PropertyConstraints, PropertyDefinition, PropertyName, PropertyValue,
    };

    fn property(name: &str, label: &str) -> PropertyDefinition {
        PropertyDefinition {
            name: PropertyName::new(name).unwrap(),
            label: label.into(),
            default: None,
            current: None,
            constraints: PropertyConstraints::Label {},
        }
    }

    #[test]
    fn groups_controls_using_the_authors_order_then_index() {
        let presentation = PropertyPresentation::from_project(&json!({
            "general": {"properties": {
                "position": {"order": 101, "index": 2},
                "clock": {"order": 101, "index": 1},
                "heading": {"order": 100, "index": 5},
                "stars": {"order": 110},
                "no_order_yet": {"order": "invalid"}
            }}
        }));
        let mut properties = [
            property("without_metadata", "Missing metadata"),
            property("position", "Position"),
            property("heading", "Clock Settings"),
            property("no_order_yet", "Missing order"),
            property("clock", "Clock"),
            property("stars", "Stars"),
        ];

        presentation.apply(&mut properties, &Default::default());

        assert_eq!(
            properties.map(|property| property.name.as_str().to_owned()),
            [
                "heading",
                "clock",
                "position",
                "stars",
                "without_metadata",
                "no_order_yet"
            ]
        );
    }

    #[test]
    fn translates_property_and_combo_labels_preserving_their_keys_and_values() {
        let presentation = PropertyPresentation::from_project(&json!({
            "general": {"localization": {"en-us": {
                "ui_clouds": "<b>Clouds</b>",
                "ui_clear": "Clear skies"
            }}}
        }));
        let application = [
            ("ui_clouds".into(), "Generic clouds".into()),
            (
                "ui_browse_properties_scheme_color".into(),
                "Scheme color".into(),
            ),
        ]
        .into();
        let cloud_value = Some(PropertyValue::Text {
            value: "stratus".into(),
        });
        let mut clouds = property("clouds", "ui_clouds");
        clouds.current = cloud_value.clone();
        clouds.constraints = PropertyConstraints::Combo {
            options: vec![
                ComboOption {
                    key: "clear".into(),
                    label: "ui_clear".into(),
                },
                ComboOption {
                    key: "stratus".into(),
                    label: "ui_unknown".into(),
                },
            ],
        };
        let mut properties = [
            clouds,
            property("schemecolor", "ui_browse_properties_scheme_color"),
        ];

        presentation.apply(&mut properties, &application);

        assert_eq!(properties[0].label, "<b>Clouds</b>");
        assert_eq!(properties[0].current, cloud_value);
        assert_eq!(properties[1].label, "Scheme color");
        let PropertyConstraints::Combo { options } = &properties[0].constraints else {
            panic!("Expected the original combo property");
        };
        assert_eq!(options[0].key, "clear");
        assert_eq!(options[0].label, "Clear skies");
        assert_eq!(options[1].key, "stratus");
        assert_eq!(options[1].label, "ui_unknown");
    }
}
