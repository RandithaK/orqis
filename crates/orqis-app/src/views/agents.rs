use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, CursorStyle, Entity,
    InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use orqis_protocol::{AgentBody, AgentRole, AgentSpec, ModelView, StepStatus, ToolGroupView};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Empty, Field, FieldGroup,
    IconButton, Modal, OrqisIcon, OrqisTheme, PageContainer, PageHeader, Segmented,
    SegmentedOption, Toggle,
};

use crate::stores::{AppStores, LiveRun};

const ALL_ROLES: [AgentRole; 4] = [
    AgentRole::Planner,
    AgentRole::Executor,
    AgentRole::Reviewer,
    AgentRole::Custom,
];

fn role_label(role: AgentRole) -> &'static str {
    match role {
        AgentRole::Planner => "Planner",
        AgentRole::Executor => "Executor",
        AgentRole::Reviewer => "Reviewer",
        AgentRole::Custom => "Custom",
    }
}

fn role_tone(role: AgentRole) -> BadgeTone {
    match role {
        AgentRole::Planner => BadgeTone::Blue,
        AgentRole::Executor => BadgeTone::Green,
        AgentRole::Reviewer => BadgeTone::Amber,
        AgentRole::Custom => BadgeTone::Gray,
    }
}

#[derive(Clone, Debug)]
struct AgentDraft {
    id: Option<String>,
    builtin: bool,
    role: AgentRole,
    model: String,
    tools: Vec<String>,
    active: bool,
    initial_name: String,
    initial_description: String,
    initial_instructions: String,
}

impl AgentDraft {
    fn new_agent(default_model: String) -> Self {
        Self {
            id: None,
            builtin: false,
            role: AgentRole::Custom,
            model: default_model,
            tools: Vec::new(),
            active: true,
            initial_name: String::new(),
            initial_description: String::new(),
            initial_instructions: String::new(),
        }
    }

    fn from_spec(spec: &AgentSpec) -> Self {
        Self {
            id: Some(spec.id.clone()),
            builtin: spec.builtin,
            role: spec.role,
            model: spec.model.clone(),
            tools: spec.tools.clone(),
            active: spec.active,
            initial_name: spec.name.clone(),
            initial_description: spec.description.clone(),
            initial_instructions: spec.instructions.clone(),
        }
    }
}

struct AgentFormInputs {
    name: Entity<InputState>,
    description: Entity<InputState>,
    instructions: Entity<TextareaState>,
    _name_sub: Subscription,
}

impl AgentFormInputs {
    fn create(draft: &AgentDraft, window: &mut Window, cx: &mut Context<AgentsView>) -> Self {
        let name_val = draft.initial_name.clone();
        let desc_val = draft.initial_description.clone();
        let instr_val = draft.initial_instructions.clone();

        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. Citation Checker")
                .default_value(name_val)
        });
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What is this agent for?")
                .default_value(desc_val)
        });
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Role-specific instructions prepended to system prompt...")
                .rows(4)
                .default_value(instr_val)
        });

        let _name_sub = cx.subscribe(&name, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });

        Self {
            name,
            description,
            instructions,
            _name_sub,
        }
    }

    fn sync_from(&self, draft: &AgentDraft, window: &mut Window, cx: &mut gpui::App) {
        let n = draft.initial_name.clone();
        let d = draft.initial_description.clone();
        let i = draft.initial_instructions.clone();
        self.name.update(cx, |s, cx| s.set_value(n, window, cx));
        self.description
            .update(cx, |s, cx| s.set_value(d, window, cx));
        self.instructions
            .update(cx, |s, cx| s.set_value(i, window, cx));
    }

    fn read_body(&self, draft: &AgentDraft, cx: &gpui::App) -> AgentBody {
        AgentBody {
            name: Some(self.name.read(cx).value().trim().to_string()),
            role: Some(draft.role),
            model: Some(draft.model.clone()),
            tools: Some(draft.tools.clone()),
            description: Some(self.description.read(cx).value().to_string()),
            instructions: Some(self.instructions.read(cx).value().to_string()),
            active: Some(draft.active),
        }
    }

    fn name_is_empty(&self, cx: &gpui::App) -> bool {
        self.name.read(cx).value().trim().is_empty()
    }
}

pub struct AgentsView {
    stores: AppStores,
    _subscriptions: Vec<Subscription>,
    selected_id: Option<String>,
    edit_draft: Option<AgentDraft>,
    edit_inputs: Option<AgentFormInputs>,
    create_open: bool,
    create_draft: AgentDraft,
    create_inputs: Option<AgentFormInputs>,
}

impl AgentsView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.observe(&stores.agents, |this, agents_entity, cx| {
                if let Some(sel) = &this.selected_id {
                    if agents_entity.read(cx).by_id(sel).is_none() {
                        this.selected_id = None;
                        this.edit_draft = None;
                    }
                }
                cx.notify();
            }),
            cx.observe(&stores.models, |_, _, cx| cx.notify()),
            cx.observe(&stores.tools, |_, _, cx| cx.notify()),
            cx.observe(&stores.run, |_, _, cx| cx.notify()),
        ];

        Self {
            stores,
            _subscriptions: subs,
            selected_id: None,
            edit_draft: None,
            edit_inputs: None,
            create_open: false,
            create_draft: AgentDraft::new_agent("coding".to_string()),
            create_inputs: None,
        }
    }

    fn default_model_id(&self, cx: &gpui::App) -> String {
        let models = &self.stores.models.read(cx).models;
        models
            .iter()
            .find(|m| m.installed && m.id == "coding")
            .or_else(|| models.iter().find(|m| m.installed))
            .or_else(|| models.first())
            .map(|m| m.id.clone())
            .unwrap_or_else(|| "coding".to_string())
    }

    fn select_agent(&mut self, spec: &AgentSpec, window: &mut Window, cx: &mut Context<Self>) {
        let draft = AgentDraft::from_spec(spec);
        self.selected_id = Some(spec.id.clone());
        if let Some(inputs) = &self.edit_inputs {
            inputs.sync_from(&draft, window, cx);
        }
        self.edit_draft = Some(draft);
        cx.notify();
    }

    fn open_create_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default_model = self.default_model_id(cx);
        let draft = AgentDraft::new_agent(default_model);
        if let Some(inputs) = &self.create_inputs {
            inputs.sync_from(&draft, window, cx);
        }
        self.create_draft = draft;
        self.create_open = true;
        cx.notify();
    }

    fn close_create_modal(&mut self, cx: &mut Context<Self>) {
        self.create_open = false;
        cx.notify();
    }

    fn close_edit_panel(&mut self, cx: &mut Context<Self>) {
        self.selected_id = None;
        self.edit_draft = None;
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.edit_draft.as_ref() else {
            return;
        };
        let Some(agent_id) = draft.id.clone() else {
            return;
        };
        let Some(inputs) = self.edit_inputs.as_ref() else {
            return;
        };
        if inputs.name_is_empty(cx) {
            return;
        }
        let patch = inputs.read_body(draft, cx);
        let stores = self.stores.clone();
        self.stores.agents.update(cx, |store, cx| {
            store.update(agent_id, patch, &stores, cx);
        });
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok("Agent updated", cx);
        });
    }

    fn reset_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let spec = self.stores.agents.read(cx).by_id(&id).cloned();
        if let Some(spec) = spec {
            self.select_agent(&spec, window, cx);
        }
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.edit_draft.as_ref() else {
            return;
        };
        if draft.builtin {
            return;
        }
        let Some(agent_id) = draft.id.clone() else {
            return;
        };
        let stores = self.stores.clone();
        self.stores.agents.update(cx, |store, cx| {
            store.delete(agent_id, &stores, cx);
        });
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok("Agent deleted", cx);
        });
        self.selected_id = None;
        self.edit_draft = None;
        cx.notify();
    }

    fn submit_create(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = self.create_inputs.as_ref() else {
            return;
        };
        if inputs.name_is_empty(cx) {
            return;
        }
        let body = inputs.read_body(&self.create_draft, cx);
        let name_label = body.name.clone().unwrap_or_default();
        let stores = self.stores.clone();
        self.stores.agents.update(cx, |store, cx| {
            store.create(body, &stores, cx);
        });
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok(format!("Agent \"{name_label}\" created"), cx);
        });
        self.create_open = false;
        cx.notify();
    }
}

#[derive(Clone, Copy)]
enum AgentLiveTone {
    Green,
    Amber,
    Gray,
    Outline,
}

fn agent_live_status(agent: &AgentSpec, active_run: Option<&LiveRun>) -> (String, AgentLiveTone) {
    if !agent.active {
        return ("Inactive".to_string(), AgentLiveTone::Outline);
    }
    if let Some(run) = active_run {
        if run.status != orqis_protocol::RunStatus::Stopped {
            if let Some(step) = run.steps.iter().find(|s| {
                s.agent_id == agent.id
                    && matches!(
                        s.status,
                        StepStatus::Running | StepStatus::Loading | StepStatus::Awaiting
                    )
            }) {
                return if step.status == StepStatus::Awaiting {
                    ("Waiting for approval".to_string(), AgentLiveTone::Amber)
                } else {
                    (format!("Working · {}", step.short), AgentLiveTone::Green)
                };
            }
        }
    }
    ("Idle".to_string(), AgentLiveTone::Gray)
}

fn model_label(model_id: &str, models: &[ModelView]) -> String {
    models
        .iter()
        .find(|m| m.id == model_id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| model_id.to_string())
}

fn tool_label(tool_id: &str, groups: Option<&[ToolGroupView]>) -> String {
    groups
        .and_then(|gs| gs.iter().find(|g| g.id == tool_id))
        .map(|g| g.name.clone())
        .unwrap_or_else(|| tool_id.to_string())
}

fn model_detail(m: &ModelView) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(p) = &m.params {
        if !p.is_empty() {
            parts.push(p.clone());
        }
    }
    for cap in m.caps.iter().take(2) {
        parts.push(cap.clone());
    }
    if !m.installed {
        parts.push("not downloaded".to_string());
    }
    parts.join(" · ")
}

#[derive(Clone, Copy)]
enum DraftTarget {
    Edit,
    Create,
}

impl DraftTarget {
    const fn id_prefix(self) -> &'static str {
        match self {
            Self::Edit => "edit-agent",
            Self::Create => "create-agent",
        }
    }
}

fn render_agent_form_fields(
    target: DraftTarget,
    draft: &AgentDraft,
    inputs: &AgentFormInputs,
    models: &[ModelView],
    tool_groups: &[ToolGroupView],
    theme: &OrqisTheme,
    cx: &mut Context<AgentsView>,
) -> gpui::Div {
    let id_prefix = target.id_prefix();
    let role_options: Vec<SegmentedOption<AgentRole>> = ALL_ROLES
        .iter()
        .map(|&r| SegmentedOption::new(r, role_label(r)))
        .collect();

    // Models: installed models + the draft's current model even if uninstalled/unknown
    let mut selectable_models: Vec<(String, String, String)> = models
        .iter()
        .filter(|m| m.installed || m.id == draft.model)
        .map(|m| (m.id.clone(), m.name.clone(), model_detail(m)))
        .collect();
    if !draft.model.is_empty()
        && !selectable_models
            .iter()
            .any(|(id, _, _)| id == &draft.model)
    {
        selectable_models.push((
            draft.model.clone(),
            draft.model.clone(),
            "Configured role / ID".to_string(),
        ));
    }

    // Tools: engine tool groups + any extra tool ID already on the draft
    let mut tool_chips: Vec<(String, String)> = tool_groups
        .iter()
        .map(|g| (g.id.clone(), g.name.clone()))
        .collect();
    for tid in &draft.tools {
        if !tool_chips.iter().any(|(id, _)| id == tid) {
            tool_chips.push((tid.clone(), tid.clone()));
        }
    }

    let role_view = cx.entity().clone();
    let active_view = cx.entity().clone();

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(Field::new("Name").child(Input::new(&inputs.name)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_between()
                .gap_3()
                .child(
                    Field::new("Role").child(
                        Segmented::new(
                            SharedString::from(format!("{id_prefix}-role")),
                            role_options,
                            draft.role,
                        )
                        .size(ButtonSize::Sm)
                        .on_change(move |role, _, cx| {
                            role_view.update(cx, |this, cx| {
                                match target {
                                    DraftTarget::Edit => {
                                        if let Some(d) = this.edit_draft.as_mut() {
                                            d.role = role;
                                        }
                                    }
                                    DraftTarget::Create => {
                                        this.create_draft.role = role;
                                    }
                                }
                                cx.notify();
                            });
                        }),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pb(px(4.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child("Active"),
                        )
                        .child(
                            Toggle::new(
                                SharedString::from(format!("{id_prefix}-active")),
                                draft.active,
                            )
                            .on_change(move |checked, _, cx| {
                                active_view.update(cx, |this, cx| {
                                    match target {
                                        DraftTarget::Edit => {
                                            if let Some(d) = this.edit_draft.as_mut() {
                                                d.active = checked;
                                            }
                                        }
                                        DraftTarget::Create => {
                                            this.create_draft.active = checked;
                                        }
                                    }
                                    cx.notify();
                                });
                            }),
                        ),
                ),
        )
        .child(Field::new("Description").child(Input::new(&inputs.description)))
        .child(
            Field::new("Role-specific instructions")
                .hint("Prepended to this agent's system prompt.")
                .child(Textarea::new(&inputs.instructions).h(px(110.0))),
        )
        .child(
            FieldGroup::new("Model").child(if selectable_models.is_empty() {
                div()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2)
                    .px_3()
                    .py_2()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child("No models loaded yet.")
            } else {
                let mut grid = div().flex().flex_wrap().gap_2();
                for (ix, (mid, mname, mdetail)) in selectable_models.into_iter().enumerate() {
                    let selected = draft.model == mid;
                    let view = cx.entity().clone();
                    let mid_click = mid.clone();
                    let (border, bg) = if selected {
                        (theme.brand, theme.brand_soft.opacity(0.6))
                    } else {
                        (theme.border, theme.surface)
                    };
                    let hover_bg = theme.surface_2;
                    grid = grid.child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-model-{ix}")))
                            .w(px(172.0))
                            .cursor(CursorStyle::PointingHand)
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(border)
                            .bg(bg)
                            .px_3()
                            .py_2()
                            .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_click(move |_, _, cx| {
                                let m = mid_click.clone();
                                view.update(cx, |this, cx| {
                                    match target {
                                        DraftTarget::Edit => {
                                            if let Some(d) = this.edit_draft.as_mut() {
                                                d.model = m;
                                            }
                                        }
                                        DraftTarget::Create => {
                                            this.create_draft.model = m;
                                        }
                                    }
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(mname),
                            )
                            .when(!mdetail.is_empty(), |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(theme.muted)
                                        .child(mdetail),
                                )
                            }),
                    );
                }
                grid
            }),
        )
        .child(FieldGroup::new("Tools").child(if tool_chips.is_empty() {
            div()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("No tool groups available.")
        } else {
            let mut row = div().flex().flex_wrap().gap_2();
            for (ix, (tid, tname)) in tool_chips.into_iter().enumerate() {
                let on = draft.tools.iter().any(|t| t == &tid);
                let view = cx.entity().clone();
                let tid_click = tid.clone();
                let (border, bg, fg) = if on {
                    (theme.brand, theme.brand_soft, theme.brand_ink)
                } else {
                    (theme.border, theme.surface, theme.muted)
                };
                let hover_fg = theme.text;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-tool-{ix}")))
                        .cursor(CursorStyle::PointingHand)
                        .rounded_full()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .px_3()
                        .py(px(4.0))
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(fg)
                        .when(!on, |el| el.hover(move |s| s.text_color(hover_fg)))
                        .on_click(move |_, _, cx| {
                            let t = tid_click.clone();
                            view.update(cx, |this, cx| {
                                let tools_vec = match target {
                                    DraftTarget::Edit => {
                                        this.edit_draft.as_mut().map(|d| &mut d.tools)
                                    }
                                    DraftTarget::Create => Some(&mut this.create_draft.tools),
                                };
                                if let Some(tools_vec) = tools_vec {
                                    if let Some(pos) = tools_vec.iter().position(|x| x == &t) {
                                        tools_vec.remove(pos);
                                    } else {
                                        tools_vec.push(t);
                                    }
                                }
                                cx.notify();
                            });
                        })
                        .child(tname),
                );
            }
            row
        }))
}

impl Render for AgentsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();

        // Lazily materialize InputState/TextareaState entities once Window is available.
        if let Some(draft) = self.edit_draft.as_ref() {
            if self.edit_inputs.is_none() {
                self.edit_inputs = Some(AgentFormInputs::create(draft, window, cx));
            }
        }
        if self.create_open && self.create_inputs.is_none() {
            let draft = self.create_draft.clone();
            self.create_inputs = Some(AgentFormInputs::create(&draft, window, cx));
        }

        let agents = self.stores.agents.read(cx).agents.clone();
        let models = self.stores.models.read(cx).models.clone();
        let tool_groups: Vec<ToolGroupView> = self
            .stores
            .tools
            .read(cx)
            .info
            .as_ref()
            .map(|i| i.groups.clone())
            .unwrap_or_default();
        let active_run = self.stores.run.read(cx).active_run().cloned();

        let new_btn_view = cx.entity().clone();
        let header = PageHeader::new("Agents")
            .subtitle("Planner, executor and reviewer agents. Each has a role, instructions, a model and a set of tools.")
            .action(
                Button::new("agents-new-btn")
                    .primary()
                    .icon(OrqisIcon::Plus)
                    .label("New Agent")
                    .on_click(move |_, window, cx| {
                        new_btn_view.update(cx, |this, cx| {
                            this.open_create_modal(window, cx);
                        });
                    }),
            );

        let body = if agents.is_empty() {
            let empty_view = cx.entity().clone();
            Card::new()
                .child(
                    Empty::new(OrqisIcon::Bot, "No agents available")
                        .hint("Agents load automatically when connected to the Orqis engine, or you can create a custom agent.")
                        .action(
                            Button::new("agents-empty-new-btn")
                                .primary()
                                .icon(OrqisIcon::Plus)
                                .label("New Agent")
                                .on_click(move |_, window, cx| {
                                    empty_view.update(cx, |this, cx| {
                                        this.open_create_modal(window, cx);
                                    });
                                }),
                        ),
                )
                .into_any_element()
        } else {
            let mut grid = div().min_w_0().flex_1().flex().flex_wrap().gap_4();

            for (ix, agent) in agents.iter().enumerate() {
                let (status_text, status_tone) = agent_live_status(agent, active_run.as_ref());
                let is_selected = self.selected_id.as_deref() == Some(agent.id.as_str());
                let tools_summary = if agent.tools.is_empty() {
                    "None".to_string()
                } else {
                    agent
                        .tools
                        .iter()
                        .map(|t| tool_label(t, Some(&tool_groups)))
                        .collect::<Vec<_>>()
                        .join(", ")
                };

                let dot_color = match status_tone {
                    AgentLiveTone::Green => theme.brand,
                    AgentLiveTone::Amber => theme.warn,
                    AgentLiveTone::Gray | AgentLiveTone::Outline => theme.border,
                };

                let toggle_id = agent.id.clone();
                let stores_toggle = self.stores.clone();
                let select_spec = agent.clone();
                let configure_spec = agent.clone();
                let select_view = cx.entity().clone();
                let configure_view = cx.entity().clone();

                let card = Card::new()
                    .w(px(330.0))
                    .flex()
                    .flex_col()
                    .p_5()
                    .when(!agent.active, |el| el.opacity(0.62))
                    .when(is_selected, |el| el.border_color(theme.brand))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .size(px(40.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(12.0))
                                    .bg(theme.surface_2)
                                    .child(icon(
                                        OrqisIcon::Bot,
                                        px(20.0),
                                        theme.text.opacity(0.85),
                                    )),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(14.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(agent.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .mt_1()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .child(
                                                Badge::new(role_label(agent.role))
                                                    .tone(role_tone(agent.role)),
                                            )
                                            .when(!agent.builtin, |el| {
                                                el.child(
                                                    Badge::new("Custom").tone(BadgeTone::Outline),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                Toggle::new(
                                    SharedString::from(format!("agent-active-toggle-{ix}")),
                                    agent.active,
                                )
                                .on_change(
                                    move |checked, _, cx| {
                                        let stores = stores_toggle.clone();
                                        let id = toggle_id.clone();
                                        stores.agents.update(cx, |store, cx| {
                                            store.update(
                                                id,
                                                AgentBody {
                                                    active: Some(checked),
                                                    ..Default::default()
                                                },
                                                &stores,
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    )
                    .child(
                        div()
                            .mt_3()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(if agent.description.is_empty() {
                                "No description provided.".to_string()
                            } else {
                                agent.description.clone()
                            }),
                    )
                    .child(
                        div()
                            .mt_4()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .text_size(px(12.5))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap_3()
                                    .child(div().text_color(theme.muted).child("Model"))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child(model_label(&agent.model, &models)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap_3()
                                    .child(div().text_color(theme.muted).child("Tools"))
                                    .child(
                                        div()
                                            .max_w(px(210.0))
                                            .truncate()
                                            .text_color(theme.text)
                                            .child(tools_summary),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .mt_4()
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(theme.border)
                            .pt_3()
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.5))
                                    .child(div().size(px(8.0)).rounded_full().bg(dot_color))
                                    .child(
                                        div()
                                            .max_w(px(165.0))
                                            .truncate()
                                            .text_color(theme.muted)
                                            .child(status_text),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("agent-config-btn-{ix}")))
                                    .ghost()
                                    .size(ButtonSize::Sm)
                                    .label(if is_selected { "Editing" } else { "Configure" })
                                    .on_click(move |_, window, cx| {
                                        let spec = configure_spec.clone();
                                        configure_view.update(cx, |this, cx| {
                                            this.select_agent(&spec, window, cx);
                                        });
                                    }),
                            ),
                    );

                grid = grid.child(
                    div()
                        .id(SharedString::from(format!("agent-card-wrap-{ix}")))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(move |_, window, cx| {
                            let spec = select_spec.clone();
                            select_view.update(cx, |this, cx| {
                                this.select_agent(&spec, window, cx);
                            });
                        })
                        .child(card),
                );
            }

            let edit_panel =
                self.edit_draft
                    .as_ref()
                    .zip(self.edit_inputs.as_ref())
                    .map(|(draft, inputs)| {
                        let close_view = cx.entity().clone();
                        let save_view = cx.entity().clone();
                        let reset_view = cx.entity().clone();
                        let delete_view = cx.entity().clone();

                        let title = if draft.initial_name.is_empty() {
                            "Configure agent".to_string()
                        } else {
                            format!("Configure {}", draft.initial_name)
                        };
                        let save_disabled = inputs.name_is_empty(cx);
                        let form = render_agent_form_fields(
                            DraftTarget::Edit,
                            draft,
                            inputs,
                            &models,
                            &tool_groups,
                            &theme,
                            cx,
                        );

                        Card::new()
                            .w(px(420.0))
                            .flex_shrink_0()
                            .child(
                                CardHeader::new(title)
                                    .icon(OrqisIcon::SlidersHorizontal)
                                    .subtitle(if draft.builtin {
                                        "Built-in agent (turn off to disable)"
                                    } else {
                                        "Custom agent"
                                    })
                                    .action(
                                        IconButton::new("edit-agent-close", OrqisIcon::X).on_click(
                                            move |_, _, cx| {
                                                close_view.update(cx, |this, cx| {
                                                    this.close_edit_panel(cx);
                                                });
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div().flex().flex_col().gap_4().p_5().child(form).child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .border_t_1()
                                        .border_color(theme.border)
                                        .pt_4()
                                        .when(!draft.builtin, |el| {
                                            el.child(
                                                Button::new("edit-agent-delete")
                                                    .danger()
                                                    .icon(OrqisIcon::Trash2)
                                                    .label("Delete")
                                                    .on_click(move |_, _, cx| {
                                                        delete_view.update(cx, |this, cx| {
                                                            this.delete_selected(cx);
                                                        });
                                                    }),
                                            )
                                        })
                                        .child(
                                            Button::new("edit-agent-reset")
                                                .ghost()
                                                .icon(OrqisIcon::RotateCcw)
                                                .label("Reset")
                                                .on_click(move |_, window, cx| {
                                                    reset_view.update(cx, |this, cx| {
                                                        this.reset_edit(window, cx);
                                                    });
                                                }),
                                        )
                                        .child(div().flex_1())
                                        .child(
                                            Button::new("edit-agent-save")
                                                .primary()
                                                .label("Save changes")
                                                .disabled(save_disabled)
                                                .on_click(move |_, _, cx| {
                                                    save_view.update(cx, |this, cx| {
                                                        this.save_edit(cx);
                                                    });
                                                }),
                                        ),
                                ),
                            )
                    });

            div()
                .flex()
                .items_start()
                .gap_5()
                .child(grid)
                .when_some(edit_panel, |el, panel| el.child(panel))
                .into_any_element()
        };

        let create_modal = if self.create_open {
            if let Some(inputs) = self.create_inputs.as_ref() {
                let draft = &self.create_draft;
                let close_backdrop = cx.entity().clone();
                let close_btn = cx.entity().clone();
                let submit_btn = cx.entity().clone();
                let create_disabled = inputs.name_is_empty(cx);
                let form = render_agent_form_fields(
                    DraftTarget::Create,
                    draft,
                    inputs,
                    &models,
                    &tool_groups,
                    &theme,
                    cx,
                );

                Some(
                    Modal::new("create-agent-modal", true, "Create agent")
                        .width(px(640.0))
                        .on_close(move |_, cx| {
                            close_backdrop.update(cx, |this, cx| {
                                this.close_create_modal(cx);
                            });
                        })
                        .child(
                            div().flex().flex_col().gap_4().p_5().child(form).child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .pt_4()
                                    .child(
                                        Button::new("create-agent-cancel")
                                            .label("Cancel")
                                            .on_click(move |_, _, cx| {
                                                close_btn.update(cx, |this, cx| {
                                                    this.close_create_modal(cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("create-agent-submit")
                                            .primary()
                                            .icon(OrqisIcon::Sparkles)
                                            .label("Create agent")
                                            .disabled(create_disabled)
                                            .on_click(move |_, _, cx| {
                                                submit_btn.update(cx, |this, cx| {
                                                    this.submit_create(cx);
                                                });
                                            }),
                                    ),
                            ),
                        ),
                )
            } else {
                None
            }
        } else {
            None
        };

        div()
            .relative()
            .size_full()
            .child(PageContainer::new().child(header).child(body))
            .when_some(create_modal, |el, modal| el.child(modal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::{LiveStep, StepIcon};
    use orqis_protocol::RunStatus;

    fn sample_agent(id: &str, active: bool, builtin: bool) -> AgentSpec {
        AgentSpec {
            id: id.to_string(),
            name: format!("Agent {id}"),
            role: AgentRole::Executor,
            model: "coding".to_string(),
            tools: vec!["fs.read".to_string()],
            description: "Test agent".to_string(),
            instructions: "Be accurate".to_string(),
            active,
            builtin,
        }
    }

    fn sample_run(steps: Vec<LiveStep>, status: RunStatus) -> LiveRun {
        LiveRun {
            id: "r1".to_string(),
            title: "Test Run".to_string(),
            prompt: "Run".to_string(),
            steps,
            status,
            elapsed: 1.0,
            artifacts: Vec::new(),
            started_at: "10:00".to_string(),
            conversation_id: "c1".to_string(),
            message_id: "m1".to_string(),
            error: None,
            final_output: String::new(),
            created_ts: 100.0,
            finished_ts: None,
            plan_sec: None,
            estimate: None,
        }
    }

    #[test]
    fn agent_live_status_reflects_active_step_and_inactive_state() {
        let inactive = sample_agent("a1", false, true);
        let (lbl, _) = agent_live_status(&inactive, None);
        assert_eq!(lbl, "Inactive");

        let coding = sample_agent("coding", true, true);
        let step = LiveStep {
            id: "s1".to_string(),
            title: "Write code".to_string(),
            short: "Code".to_string(),
            agent_id: "coding".to_string(),
            model_id: "qwen-4b".to_string(),
            icon: StepIcon::Code,
            depends_on: Vec::new(),
            status: StepStatus::Running,
            progress: 50.0,
            duration_sec: None,
            tokens: 100,
            token_budget: 8192,
            approval: false,
            output: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            files: Vec::new(),
            files_abs: Vec::new(),
            error: None,
            warning: None,
            started_at: None,
            finished_at: None,
        };
        let run = sample_run(vec![step], RunStatus::Running);
        let (lbl, _) = agent_live_status(&coding, Some(&run));
        assert_eq!(lbl, "Working · Code");
    }

    #[test]
    fn role_metadata_covers_all_variants() {
        assert_eq!(role_label(AgentRole::Planner), "Planner");
        assert_eq!(role_label(AgentRole::Executor), "Executor");
        assert_eq!(role_label(AgentRole::Reviewer), "Reviewer");
        assert_eq!(role_label(AgentRole::Custom), "Custom");
        assert_eq!(role_tone(AgentRole::Planner), BadgeTone::Blue);
        assert_eq!(role_tone(AgentRole::Executor), BadgeTone::Green);
        assert_eq!(role_tone(AgentRole::Reviewer), BadgeTone::Amber);
        assert_eq!(role_tone(AgentRole::Custom), BadgeTone::Gray);
    }
}
