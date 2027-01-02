use crate::{Rendered, SpotKind};
use serde_json::{Value, json};
use signxline_core::tabs::{TabInput, TabType};
use std::collections::BTreeMap;

pub type RoleId = String;

impl Rendered {
    /// Fixed recipient tabs in placement order within each role.
    pub fn tabs(&self, document_id: &str) -> BTreeMap<RoleId, Vec<(TabType, TabInput)>> {
        let mut roles = BTreeMap::<_, Vec<_>>::new();
        for s in &self.spots {
            let mut tab = TabInput {
                document_id: Some(document_id.into()),
                page_number: Some(s.page.to_string()),
                x_position: Some(s.x.to_string()),
                y_position: Some(s.y.to_string()),
                tab_label: Some(s.id.clone()),
                tooltip: s.label.clone(),
                ..Default::default()
            };
            if s.kind == SpotKind::Sign {
                tab.scale_value = Some("1".into());
            } else {
                tab.width = Some(s.width.to_string());
                tab.height = Some(s.height.to_string());
            }
            if matches!(
                s.kind,
                SpotKind::Text
                    | SpotKind::Number
                    | SpotKind::Title
                    | SpotKind::Company
                    | SpotKind::Checkbox
                    | SpotKind::List
            ) {
                tab.required = Some(s.required.to_string());
            }
            roles
                .entry(s.role.clone())
                .or_default()
                .push((s.kind.tab(), tab));
        }
        roles
    }

    /// The recipient request's `tabs` object for each role with spots.
    pub fn tabs_json(&self, document_id: &str) -> BTreeMap<RoleId, Value> {
        self.tabs(document_id)
            .into_iter()
            .map(|(role, tabs)| {
                let mut lists = BTreeMap::<_, Vec<_>>::new();
                for (kind, t) in tabs {
                    let mut item = json!({
                        "documentId":t.document_id,"pageNumber":t.page_number,
                        "xPosition":t.x_position,"yPosition":t.y_position,"tabLabel":t.tab_label
                    });
                    for (key, value) in [
                        ("tooltip", t.tooltip),
                        ("required", t.required),
                        ("width", t.width),
                        ("height", t.height),
                        ("scaleValue", t.scale_value),
                    ] {
                        if let Some(value) = value {
                            item[key] = Value::String(value);
                        }
                    }
                    lists.entry(kind.list_name()).or_default().push(item);
                }
                (role, json!(lists))
            })
            .collect()
    }
}
