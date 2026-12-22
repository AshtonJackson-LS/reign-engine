//! The UI's tick, like Unity's EventSystem: what the pointer is over, what
//! it pressed and clicked, which element navigation has selected, and the
//! messages that sends. It runs before the Behaviours' `fixed_update`, so a
//! script sees this tick's clicks.
//!
//! It also keeps each canvas's screen stack: which [`UiScreen`] shows, and
//! the ones Back returns to.

use reign::assets::{Handle, SceneAsset};
use reign::core::Pointer;
use reign::scene::{ObjectId, Scene};

use super::layout::{Cells, reference_layout};
use super::{
    ButtonAction, Canvas, UiButton, UiScreen, UiSlider, UiState, UiToggle, by_index, canvas_of,
    interactable, screen_of, screens_of, selectable_at, start_screen,
};
use crate::runtime::Message;

/// A message the UI sends: from which element, to which object, and
/// whether it's the copy a button's canvas gets (left out of `events`).
type Sent = (ObjectId, ObjectId, Message, bool);

/// What the UI is doing: part of the simulation, cloned and hashed with the
/// rest of the [`World`](crate::World).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct EventSystem {
    /// The selectable under the pointer.
    pub hovered: Option<ObjectId>,
    /// The selectable the pointer went down on, until it comes up.
    pub pressed: Option<ObjectId>,
    /// The selectable navigation is on (or the last one clicked).
    pub selected: Option<ObjectId>,
    /// The pointer was over a UI element that catches it this tick.
    pub over_ui: bool,
    /// Buttons clicked this tick.
    pub clicked: Vec<ObjectId>,
    /// What the UI did this tick: the element, and the message it sent
    /// (name and number), in order. `--simulate` reports these.
    pub events: Vec<(ObjectId, String, i64)>,
    /// Each canvas with screens, and its stack: the screen showing last,
    /// the ones Back returns to before it.
    pub screens: Vec<(ObjectId, Vec<ObjectId>)>,
    /// What buttons asked of the world this tick: a scene to load, or to
    /// quit. The runtime carries them out.
    pub requests: Vec<FlowRequest>,
    was_down: bool,
}

/// Something a button's action asks of the game beyond the UI.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FlowRequest {
    LoadScene(Handle<SceneAsset>),
    Quit,
}

/// The navigation actions pressed this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nav {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
}

impl Nav {
    fn any(self) -> bool {
        self.up || self.down || self.left || self.right
    }
}

impl EventSystem {
    /// One tick: the pointer, then navigation, then each selectable's
    /// state. `submit` says whether a canvas's submit action (by name) was
    /// pressed this tick. Returns the messages to send, in order.
    pub fn tick(
        &mut self,
        scene: &mut Scene,
        pointer: Pointer,
        nav: Nav,
        submit: &dyn Fn(&str) -> bool,
        cells: Cells,
    ) -> Vec<(ObjectId, Message)> {
        let mut out: Vec<Sent> = Vec::new();
        self.clicked.clear();
        self.events.clear();
        self.requests.clear();
        self.sync_screens(scene);
        let live = |s: &Scene, id: Option<ObjectId>| {
            id.filter(|&i| s.contains(i) && s.is_active(i) && canvas_of(s, i).is_some())
        };
        self.pressed = live(scene, self.pressed);
        self.selected = live(scene, self.selected);

        // The pointer.
        let target = live(scene, pointer.index().and_then(|i| by_index(scene, i)));
        self.over_ui = target.is_some();
        let over = target.and_then(|t| selectable_at(scene, t)).filter(|&s| interactable(scene, s));
        self.hovered = over;
        let down = pointer.down;
        if down && !self.was_down {
            self.pressed = over;
            if over.is_some() {
                self.selected = over;
            }
        }
        if down
            && let Some(p) = self.pressed
            && over == Some(p)
            && scene.has::<UiSlider>(p)
        {
            let at = i64::from(pointer.at[0]);
            set_slider(scene, p, &mut out, |s| {
                s.min
                    + ((i64::from(s.max - s.min) * at + i64::from(Pointer::SPAN / 2))
                        / i64::from(Pointer::SPAN)) as i32
            });
        }
        // A click is a release over what was pressed.
        if !down
            && self.was_down
            && let Some(p) = self.pressed.take()
            && over == Some(p)
        {
            self.activate(scene, p, &mut out);
        }
        self.was_down = down;

        // Navigation, on the canvases that want it.
        let navigable: Vec<ObjectId> = selectables(scene)
            .into_iter()
            .filter(|&s| interactable(scene, s))
            .filter(|&s| {
                canvas_of(scene, s)
                    .and_then(|c| scene.get::<Canvas>(c))
                    .is_some_and(|c| c.navigation)
            })
            .collect();
        let submitted = |scene: &Scene, id: ObjectId| {
            canvas_of(scene, id)
                .and_then(|c| scene.get::<Canvas>(c))
                .is_some_and(|c| submit(&c.submit_action))
        };
        match self.selected.filter(|s| navigable.contains(s)) {
            None if !navigable.is_empty() => {
                let first = navigable.first().copied();
                let wants = nav.any() || first.is_some_and(|f| submitted(scene, f));
                if wants {
                    // The first press selects; the canvas may say where.
                    let preferred = scene
                        .iter::<Canvas>()
                        .filter(|(_, c)| c.navigation)
                        .find_map(|(_, c)| c.first_selected)
                        .filter(|f| navigable.contains(f));
                    self.selected = preferred.or(first);
                }
            }
            None => {}
            Some(current) => {
                if scene.has::<UiSlider>(current) && (nav.left || nav.right) {
                    let delta = if nav.right { 1 } else { -1 };
                    set_slider(scene, current, &mut out, |s| s.value + delta * s.step.max(1));
                } else if nav.any() {
                    let layout = reference_layout(scene, cells);
                    if let Some(next) = neighbour(&layout, current, &navigable, nav) {
                        self.selected = Some(next);
                    }
                }
                if submitted(scene, current) {
                    self.activate(scene, current, &mut out);
                }
            }
        }
        // A canvas's back action goes back a screen.
        let backs: Vec<ObjectId> = self
            .screens
            .iter()
            .map(|(c, _)| *c)
            .filter(|&c| {
                scene
                    .get::<Canvas>(c)
                    .is_some_and(|c| !c.back_action.is_empty() && submit(&c.back_action))
            })
            .collect();
        for canvas in backs {
            self.back(scene, canvas);
        }

        let flow = std::mem::take(&mut self.events);
        self.events = out
            .iter()
            .filter(|(.., copy)| !copy)
            .filter_map(|(from, _, m, _)| match m {
                Message::Custom { name, value } => Some((*from, name.clone(), *value)),
                _ => None,
            })
            .collect();
        self.events.extend(flow);

        // Each selectable's state, for its tint.
        for id in selectables(scene) {
            let state = if !interactable(scene, id) {
                UiState::Disabled
            } else if self.pressed == Some(id)
                && (self.hovered == Some(id) || scene.has::<UiSlider>(id))
            {
                UiState::Pressed
            } else if self.hovered == Some(id) {
                UiState::Hover
            } else if self.selected == Some(id) {
                UiState::Selected
            } else {
                UiState::Normal
            };
            set_state(scene, id, state);
        }
        out.into_iter().map(|(_, to, m, _)| (to, m)).collect()
    }

    /// Clicks a button (its message, then its action) or flips a toggle.
    fn activate(&mut self, scene: &mut Scene, id: ObjectId, out: &mut Vec<Sent>) {
        let index = i64::from(id.index);
        if let Some(b) = scene.get::<UiButton>(id).filter(|b| b.interactable).cloned() {
            self.clicked.push(id);
            if !b.message.is_empty() {
                let to = b.target.unwrap_or(id);
                out.push((id, to, Message::with(b.message.clone(), index), false));
                // Its canvas hears it too, so one script can run a menu.
                if let Some(canvas) = canvas_of(scene, id).filter(|&c| c != to) {
                    out.push((id, canvas, Message::with(b.message.clone(), index), true));
                }
            }
            match b.action {
                ButtonAction::None => {}
                ButtonAction::OpenScreen => {
                    if let Some(screen) = b.screen {
                        self.open(scene, screen);
                    }
                }
                ButtonAction::Back => {
                    if let Some((_, canvas)) = screen_of(scene, id) {
                        self.back(scene, canvas);
                    }
                }
                ButtonAction::LoadScene => {
                    if !b.scene.is_none() {
                        self.requests.push(FlowRequest::LoadScene(b.scene));
                        self.events.push((id, "LoadScene".to_owned(), 0));
                    }
                }
                ButtonAction::Quit => {
                    self.requests.push(FlowRequest::Quit);
                    self.events.push((id, "Quit".to_owned(), 0));
                }
            }
        }
        if let Some(t) = scene.get_mut::<UiToggle>(id).filter(|t| t.interactable) {
            t.on = !t.on;
            if !t.message.is_empty() {
                let on = i64::from(t.on);
                out.push((id, t.target.unwrap_or(id), Message::with(t.message.clone(), on), false));
            }
        }
    }
}

impl EventSystem {
    /// Starts each canvas's stack on its start screen, forgets canvases
    /// that are gone, drops screens that are, and makes the top screen the
    /// only active one.
    pub fn sync_screens(&mut self, scene: &mut Scene) {
        self.screens.retain(|(c, _)| !screens_of(scene, *c).is_empty());
        for (canvas, stack) in &mut self.screens {
            let screens = screens_of(scene, *canvas);
            stack.retain(|s| screens.contains(s));
        }
        let canvases: Vec<ObjectId> = scene.iter::<Canvas>().map(|(id, _)| id).collect();
        for canvas in canvases {
            let known = self.screens.iter().position(|(c, _)| *c == canvas);
            let empty = known.is_none_or(|i| self.screens[i].1.is_empty());
            if !empty {
                continue;
            }
            let Some(start) = start_screen(scene, canvas) else { continue };
            match known {
                Some(i) => self.screens[i].1.push(start),
                None => self.screens.push((canvas, vec![start])),
            }
        }
        self.screens.sort_by_key(|(c, _)| *c);
        for (canvas, stack) in &self.screens {
            let top = stack.last().copied();
            for s in screens_of(scene, *canvas) {
                let on = Some(s) == top;
                if scene.object(s).is_some_and(|o| o.active != on)
                    && let Some(o) = scene.object_mut(s)
                {
                    o.active = on;
                }
            }
        }
    }

    /// The screen showing on `canvas`, if it has screens.
    pub fn current_screen(&self, canvas: ObjectId) -> Option<ObjectId> {
        self.screens.iter().find(|(c, _)| *c == canvas).and_then(|(_, s)| s.last().copied())
    }

    /// Shows `screen` on its canvas, remembering the one showing for Back.
    /// A screen already on the stack is gone back to instead, so menus
    /// that lead in a circle don't pile up.
    pub fn open(&mut self, scene: &mut Scene, screen: ObjectId) {
        let Some((screen, canvas)) = screen_of(scene, screen) else { return };
        self.sync_screens(scene);
        let Some(i) = self.screens.iter().position(|(c, _)| *c == canvas) else { return };
        let stack = &mut self.screens[i].1;
        if stack.last() == Some(&screen) {
            return;
        }
        match stack.iter().position(|&s| s == screen) {
            Some(at) => stack.truncate(at + 1),
            None => stack.push(screen),
        }
        self.shown(scene, canvas, screen);
    }

    /// Goes back a screen on `canvas`: nothing on its first.
    pub fn back(&mut self, scene: &mut Scene, canvas: ObjectId) -> bool {
        self.sync_screens(scene);
        let Some(i) = self.screens.iter().position(|(c, _)| *c == canvas) else { return false };
        let stack = &mut self.screens[i].1;
        if stack.len() < 2 {
            return false;
        }
        stack.pop();
        let Some(&screen) = stack.last() else { return false };
        self.shown(scene, canvas, screen);
        true
    }

    /// After a screen change: actives, the selection on the new screen,
    /// and a `"ScreenShown"` event.
    fn shown(&mut self, scene: &mut Scene, canvas: ObjectId, screen: ObjectId) {
        self.sync_screens(scene);
        self.pressed = None;
        self.hovered = None;
        let navigates = scene.get::<Canvas>(canvas).is_some_and(|c| c.navigation);
        let first = scene.get::<UiScreen>(screen).and_then(|s| s.first_selected);
        let on_screen =
            |s: &Scene, id: ObjectId| screen_of(s, id).is_some_and(|(sc, _)| sc == screen);
        let candidates: Vec<ObjectId> = selectables(scene)
            .into_iter()
            .filter(|&s| on_screen(scene, s) && interactable(scene, s))
            .collect();
        self.selected = if navigates {
            first.filter(|f| candidates.contains(f)).or_else(|| candidates.first().copied())
        } else {
            None
        };
        self.events.push((screen, "ScreenShown".to_owned(), i64::from(screen.index)));
    }
}

/// Every button, toggle and slider on an active canvas, in hierarchy order.
pub fn selectables(scene: &Scene) -> Vec<ObjectId> {
    // From the components, not the whole scene: a game has thousands of
    // objects and few controls.
    let buttons = scene.iter::<UiButton>().map(|(id, _)| id);
    let toggles = scene.iter::<UiToggle>().map(|(id, _)| id);
    let sliders = scene.iter::<UiSlider>().map(|(id, _)| id);
    let mut found: Vec<ObjectId> = buttons.chain(toggles).chain(sliders).collect();
    found.retain(|&id| canvas_of(scene, id).is_some());
    // Where each is among its siblings, from the top down.
    found.sort_by_cached_key(|&id| {
        let mut path = Vec::new();
        let mut at = Some(id);
        while let Some(o) = at {
            at = scene.parent(o);
            let among = at.map_or(scene.roots(), |p| scene.children(p));
            path.push(among.iter().position(|&c| c == o));
        }
        path.reverse();
        path
    });
    found.dedup();
    found
}

/// Sets a slider's value to what `to` makes of it (snapped), sending its
/// message if that changed it.
fn set_slider(
    scene: &mut Scene,
    id: ObjectId,
    out: &mut Vec<Sent>,
    to: impl FnOnce(&UiSlider) -> i32,
) {
    let Some(s) = scene.get::<UiSlider>(id) else { return };
    let value = s.snapped(to(s));
    if value == s.value {
        return;
    }
    let (message, target) = (s.message.clone(), s.target.unwrap_or(id));
    if let Some(s) = scene.get_mut::<UiSlider>(id) {
        s.value = value;
    }
    if !message.is_empty() {
        out.push((id, target, Message::with(message, i64::from(value)), false));
    }
}

fn set_state(scene: &mut Scene, id: ObjectId, state: UiState) {
    // Only written when it changes, so an idle UI copies nothing.
    if scene.get::<UiButton>(id).is_some_and(|b| b.state != state)
        && let Some(b) = scene.get_mut::<UiButton>(id)
    {
        b.state = state;
    }
    if scene.get::<UiToggle>(id).is_some_and(|t| t.state != state)
        && let Some(t) = scene.get_mut::<UiToggle>(id)
    {
        t.state = state;
    }
    if scene.get::<UiSlider>(id).is_some_and(|s| s.state != state)
        && let Some(s) = scene.get_mut::<UiSlider>(id)
    {
        s.state = state;
    }
}

/// The candidate nearest `from` in the direction pressed: straight along
/// it counts, off to the side counts double.
fn neighbour(
    layout: &super::UiLayout,
    from: ObjectId,
    candidates: &[ObjectId],
    nav: Nav,
) -> Option<ObjectId> {
    use reign::ui::Dir;
    let dir = if nav.up {
        Dir::Up
    } else if nav.down {
        Dir::Down
    } else if nav.left {
        Dir::Left
    } else {
        Dir::Right
    };
    let rect = |id| layout.get(id).map(|e| e.rect);
    let others = candidates.iter().filter(|&&c| c != from).filter_map(|&c| Some((c, rect(c)?)));
    reign::ui::nearest(rect(from)?, others, dir)
}
