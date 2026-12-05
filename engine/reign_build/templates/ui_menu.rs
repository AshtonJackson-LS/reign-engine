use reign_engine::prelude::*;

/// UiMenu: answers a menu's buttons, toggles and sliders. Put it on the
/// Canvas (or any object) and set each button's, toggle's and slider's
/// `target` to that object: their messages come here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct UiMenu {
    /// A UiText that shows how many times a button was clicked.
    pub clicks_label: Option<ObjectId>,
    /// A UiText that shows the slider's value.
    pub value_label: Option<ObjectId>,
    /// Clicks so far. Fields are game state: Play/Stop and replays keep it.
    pub clicks: i32,
}

impl Behaviour<World> for UiMenu {
    /// Messages from the UI: `"Click"` from a button (its number is the
    /// button's object index), `"Toggled"` from a toggle (1 on, 0 off) and
    /// `"ValueChanged"` from a slider (its new value).
    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        let Message::Custom { name, value } = &msg.body else { return };
        let Some(menu) = ctx.get::<UiMenu>(me).cloned() else { return };
        match name.as_str() {
            "Click" => {
                let clicks = menu.clicks + 1;
                if let Some(m) = ctx.get_mut::<UiMenu>(me) {
                    m.clicks = clicks;
                }
                if let Some(label) = menu.clicks_label {
                    ctx.set_text(label, format!("Clicks: {clicks}"));
                }
            }
            "ValueChanged" => {
                if let Some(label) = menu.value_label {
                    ctx.set_text(label, format!("Volume {value}"));
                }
                // 0-100 from the slider, as the effects' volume.
                ctx.set_volumes(100, 100, (*value).clamp(0, 100) as u8);
            }
            "Toggled" => {
                // Something a toggle switches; here, greying out the
                // clicks label while it's off.
                if let Some(label) = menu.clicks_label {
                    let grey = if *value == 1 { Rgba8::WHITE } else { Rgba8::rgb(140, 140, 150) };
                    ctx.set_ui_color(label, grey);
                }
            }
            _ => {}
        }
    }
}
