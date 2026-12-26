use crate::api::{ApiClient, ApiError, ApiResult};
use crate::de;
use autopilot_contracts::devices::fact_text;
pub use autopilot_contracts::made_devices::{checked_template, Driver, MadeTemplateSave, MadeTemplateView};
use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceTemplates {
    #[serde(deserialize_with = "de::vec")]
    pub templates: Vec<MadeTemplateView>,
    /// The templates that come with Autopilot and cannot be deleted.
    #[serde(deserialize_with = "de::vec")]
    pub built_in: Vec<String>,
}

impl DeviceTemplates {
    pub fn can_delete(&self, template: &MadeTemplateView) -> bool {
        !self.built_in.contains(&template.id)
    }
}

/// `Docker · 2 processors · 4 GB · autopilot-device`
pub fn template_line(template: &MadeTemplateView) -> String {
    let engine = template.driver().map_or(template.driver.as_str(), |driver| driver.label());
    let processors = if template.cpus == 1 { "1 processor".to_owned() } else { format!("{} processors", template.cpus) };
    format!("{engine} · {processors} · {} GB · {}", gigabytes(template.memory_mb), template.image)
}

pub fn problem_line(template: &MadeTemplateView) -> Option<String> {
    template.problem.as_ref().map(|problem| format!("Not used: {}. Save it again to have it tried once more.", problem.trim_end_matches('.')))
}

pub fn gigabytes(memory_mb: i64) -> String {
    let tenths = (memory_mb * 10 + 512) / 1024;
    if tenths % 10 == 0 { (tenths / 10).to_string() } else { format!("{}.{}", tenths / 10, tenths % 10) }
}

/// What the dialog's fields hold.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TemplateForm {
    pub project_id: Option<String>,
    pub name: String,
    pub driver: usize,
    pub image: String,
    pub cpus: String,
    pub memory: String,
    pub facts: String,
}

impl TemplateForm {
    pub fn of(template: &MadeTemplateView) -> Self {
        Self {
            project_id: template.project_id.clone(),
            name: template.name.clone(),
            driver: Driver::ALL.iter().position(|driver| Some(*driver) == template.driver()).unwrap_or_default(),
            image: template.image.clone(),
            cpus: template.cpus.to_string(),
            memory: gigabytes(template.memory_mb),
            facts: template.facts.iter().map(|fact| fact_text(&fact.key, &fact.value)).collect::<Vec<_>>().join(", "),
        }
    }

    /// What to save, or what is wrong with it. An empty size takes the engine's own.
    pub fn save(&self) -> Result<MadeTemplateSave, String> {
        let number = |text: &str| match text.trim() {
            "" => Ok(None),
            text => text.parse::<f64>().ok().filter(|number| number.is_finite()).map(Some).ok_or_else(|| "Give the processors and the memory as numbers.".to_owned()),
        };
        let facts: Vec<String> = self.facts.split([',', '\n']).map(str::trim).filter(|fact| !fact.is_empty()).map(str::to_owned).collect();
        let save = MadeTemplateSave {
            project_id: self.project_id.clone(),
            name: self.name.trim().to_owned(),
            driver: Driver::ALL.get(self.driver).map(|driver| driver.as_str().to_owned()),
            image: self.image.trim().to_owned(),
            cpus: number(&self.cpus)?.map(|cpus| cpus as i64),
            memory_mb: number(&self.memory)?.map(|memory| (memory * 1024.).round() as i64),
            facts: Some(facts),
        };
        checked_template(&save).map(|_| save)
    }
}

fn read(answer: serde_json::Value) -> ApiResult<DeviceTemplates> {
    serde_json::from_value(answer).map_err(|error| ApiError::Decode(error.to_string()))
}

impl ApiClient {
    pub fn device_templates(&self) -> ApiResult<DeviceTemplates> {
        self.get_json("/api/device-templates")
    }

    pub fn save_device_template(&self, save: &MadeTemplateSave) -> ApiResult<DeviceTemplates> {
        self.send_json("POST", "/api/device-templates", serde_json::json!(save)).and_then(read)
    }

    pub fn delete_device_template(&self, id: &str) -> ApiResult<DeviceTemplates> {
        self.send_json("DELETE", &format!("/api/device-templates/{}", crate::api::encode(id)), serde_json::json!({})).and_then(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> TemplateForm {
        TemplateForm { name: " Android ".into(), image: "registry.example.com/team/android:3".into(), cpus: "4".into(), memory: "1.5".into(), facts: "toolchain.java=21, net.vpn".into(), ..Default::default() }
    }

    #[test]
    fn a_form_keeps_what_the_template_had() {
        let template = checked_template(&form().save().unwrap()).unwrap();
        assert_eq!((template.name.as_str(), template.cpus, template.memory_mb), ("Android", 4, 1536));
        assert_eq!(template_line(&template), "Docker · 4 processors · 1.5 GB · registry.example.com/team/android:3");
        let again = checked_template(&TemplateForm::of(&template).save().unwrap()).unwrap();
        assert_eq!(again, template);
    }

    #[test]
    fn an_empty_size_takes_the_engines_own() {
        let mac = TemplateForm { driver: 2, cpus: String::new(), memory: " ".into(), ..form() };
        let template = checked_template(&mac.save().unwrap()).unwrap();
        assert_eq!((template.driver(), template.cpus, template.memory_mb), (Some(Driver::Tart), 4, 8192));
    }

    #[test]
    fn what_is_wrong_is_said_before_it_is_sent() {
        assert!(TemplateForm { cpus: "many".into(), ..form() }.save().unwrap_err().contains("numbers"));
        assert!(TemplateForm { image: "--privileged".into(), ..form() }.save().is_err());
        assert!(TemplateForm { facts: "api.token=abc".into(), ..form() }.save().unwrap_err().contains("secret"));
    }

    #[test]
    fn only_templates_a_person_made_can_be_deleted_and_a_broken_one_says_why() {
        let mut template = checked_template(&form().save().unwrap()).unwrap();
        template.id = "template_linux".into();
        let known = DeviceTemplates { templates: vec![template.clone()], built_in: vec!["template_linux".into()] };
        assert!(!known.can_delete(&template));
        assert_eq!(problem_line(&template), None);
        template.id = "template_1".into();
        template.problem = Some("a device made from it had no toolchain.java".into());
        assert!(known.can_delete(&template));
        assert!(problem_line(&template).unwrap().starts_with("Not used: a device made from it had no toolchain.java. Save"));
    }
}
