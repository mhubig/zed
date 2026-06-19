//! A modal for configuring and creating a new agent thread. It edits the same
//! remembered settings that `agent: new thread` (⌘n) applies directly.

use std::path::PathBuf;

use std::sync::Arc;

use fs::Fs;
use git_ui::branch_picker::{SelectBranchCallback, select_popover};
use gpui::{DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Subscription, WeakEntity};
use language_model::{LanguageModel, LanguageModelRegistry};
use picker::popover_menu::PickerPopoverMenu;
use settings::{
    LanguageModelProviderSetting, LanguageModelSelection, SettingsStore, update_settings_file,
};
use ui::{ContextMenu, DropdownMenu, PopoverMenu, PopoverMenuHandle, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{DismissDecision, ModalView};

use crate::Agent;
use crate::agent_panel::AgentPanel;
use crate::language_model_selector::{LanguageModelSelector, language_model_selector};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeMode {
    Current,
    New,
    Existing(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewThreadAgent {
    Agent(Agent),
    Terminal,
}

impl NewThreadAgent {
    pub fn is_native(&self) -> bool {
        matches!(self, NewThreadAgent::Agent(agent) if agent.is_native())
    }

    pub fn label(&self) -> SharedString {
        match self {
            NewThreadAgent::Agent(agent) => agent.label(),
            NewThreadAgent::Terminal => "Terminal".into(),
        }
    }
}

impl WorktreeMode {
    fn label(&self) -> SharedString {
        match self {
            WorktreeMode::Current => "Current worktree".into(),
            WorktreeMode::New => "New worktree".into(),
            WorktreeMode::Existing(_) => "Existing worktree".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct NewThreadConfig {
    pub worktree_mode: WorktreeMode,
    /// `None` means a detached HEAD on the default branch. Only used for [`WorktreeMode::New`].
    pub branch: Option<SharedString>,
    pub agent: NewThreadAgent,
    // The model is deliberately omitted: the dialog's model picker auto-saves it
    // into the `default_model` setting, which thread creation reads from.
}

pub(crate) fn model_selection_from_language_model(
    model: &dyn LanguageModel,
) -> LanguageModelSelection {
    LanguageModelSelection {
        provider: LanguageModelProviderSetting(model.provider_id().0.to_string()),
        model: model.id().0.to_string(),
        enable_thinking: model.supports_thinking(),
        effort: model
            .default_effort_level()
            .map(|effort| effort.value.to_string()),
        speed: None,
    }
}

pub struct NewThreadDialog {
    panel: WeakEntity<AgentPanel>,
    focus_handle: FocusHandle,
    model_selector: Entity<LanguageModelSelector>,
    model_menu_handle: PopoverMenuHandle<LanguageModelSelector>,
    branch: Option<SharedString>,
    /// Transient `Existing` override; New/Current live in the `always_new_worktree` setting instead.
    worktree_override: Option<WorktreeMode>,
    existing_worktrees: Vec<(PathBuf, SharedString)>,
    /// Gates [`ModalView::on_before_dismiss`] so only Create/Cancel close the dialog.
    dismissed_intentionally: bool,
    _subscriptions: Vec<Subscription>,
}

impl NewThreadDialog {
    pub(crate) fn new(
        panel: WeakEntity<AgentPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        // Keep the field labels in sync with the auto-saved settings / selected agent.
        let mut subscriptions = vec![cx.observe_global::<SettingsStore>(|_, cx| cx.notify())];
        if let Some(panel) = panel.upgrade() {
            subscriptions.push(cx.observe(&panel, |_, _, cx| cx.notify()));
        }

        let fs = <dyn Fs>::global(cx);
        let model_selector = cx.new({
            let focus_handle = focus_handle.clone();
            move |cx| {
                language_model_selector(
                    |cx| LanguageModelRegistry::read_global(cx).default_model(),
                    {
                        let fs = fs.clone();
                        move |model, cx| {
                            let selection = model_selection_from_language_model(model.as_ref());
                            update_settings_file(fs.clone(), cx, move |settings, _cx| {
                                settings.agent.get_or_insert_default().set_model(selection);
                            });
                        }
                    },
                    {
                        let fs = fs.clone();
                        move |model, should_be_favorite, cx| {
                            crate::favorite_models::toggle_in_settings(
                                model,
                                should_be_favorite,
                                fs.clone(),
                                cx,
                            );
                        }
                    },
                    true,
                    focus_handle,
                    window,
                    cx,
                )
            }
        });

        if let Some(panel) = panel.upgrade()
            && let Some(repository) = panel.read(cx).active_repository(cx)
        {
            let worktrees = repository.update(cx, |repository, _cx| repository.worktrees());
            cx.spawn(async move |this, cx| {
                let worktrees = worktrees.await.log_err()?.log_err()?;
                this.update(cx, |this, cx| {
                    this.existing_worktrees = worktrees
                        .into_iter()
                        .filter(|worktree| !worktree.is_main)
                        .map(|worktree| {
                            let name = worktree
                                .path
                                .file_name()
                                .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
                                .unwrap_or_else(|| SharedString::from(worktree.path.to_string_lossy().into_owned()));
                            (worktree.path, name)
                        })
                        .collect();
                    cx.notify();
                })
                .log_err();
                Some(())
            })
            .detach();
        }

        Self {
            panel,
            focus_handle,
            model_selector,
            model_menu_handle: PopoverMenuHandle::default(),
            branch: None,
            worktree_override: None,
            existing_worktrees: Vec::new(),
            dismissed_intentionally: false,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn set_branch(&mut self, branch: Option<SharedString>, cx: &mut Context<Self>) {
        self.branch = branch;
        cx.notify();
    }

    /// `New`/`Current` persist into the `always_new_worktree` setting; `Existing` is transient.
    pub(crate) fn set_worktree_mode(&mut self, mode: WorktreeMode, cx: &mut Context<Self>) {
        match &mode {
            WorktreeMode::New | WorktreeMode::Current => {
                let always_new = matches!(mode, WorktreeMode::New);
                if let Some(panel) = self.panel.upgrade() {
                    panel.update(cx, |panel, cx| panel.set_always_new_worktree(always_new, cx));
                }
                self.worktree_override = None;
            }
            WorktreeMode::Existing(_) => {
                self.worktree_override = Some(mode);
            }
        }
        cx.notify();
    }

    fn effective_worktree_mode(&self, cx: &App) -> WorktreeMode {
        self.worktree_override.clone().unwrap_or_else(|| {
            self.config(cx)
                .map(|config| config.worktree_mode)
                .unwrap_or(WorktreeMode::New)
        })
    }

    pub(crate) fn create_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let branch = self.branch.clone();
        let worktree_override = self.worktree_override.clone();
        if let Some(panel) = self.panel.upgrade() {
            panel.update(cx, |panel, cx| {
                let mut config = panel.new_thread_config(cx);
                if let Some(mode) = worktree_override {
                    config.worktree_mode = mode;
                }
                config.branch = branch;
                panel.create_thread_from_config(&config, None, window, cx);
            });
        }
        self.dismissed_intentionally = true;
        cx.emit(DismissEvent);
    }

    pub(crate) fn cancel(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed_intentionally = true;
        cx.emit(DismissEvent);
    }

    fn config(&self, cx: &App) -> Option<NewThreadConfig> {
        self.panel
            .upgrade()
            .map(|panel| panel.read(cx).new_thread_config(cx))
    }

    pub(crate) fn worktree_field_visible(&self, cx: &App) -> bool {
        self.panel
            .upgrade()
            .is_some_and(|panel| panel.read(cx).project_has_git_repo(cx))
    }

    pub(crate) fn model_field_visible(&self, cx: &App) -> bool {
        self.config(cx).is_some_and(|config| config.agent.is_native())
    }

    pub(crate) fn branch_editable(&self, cx: &App) -> bool {
        self.worktree_field_visible(cx)
            && matches!(self.effective_worktree_mode(cx), WorktreeMode::New)
    }

    #[cfg(test)]
    pub(crate) fn existing_worktree_paths(&self) -> Vec<PathBuf> {
        self.existing_worktrees
            .iter()
            .map(|(path, _name)| path.clone())
            .collect()
    }
}

impl Focusable for NewThreadDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for NewThreadDialog {}

impl ModalView for NewThreadDialog {
    fn fade_out_background(&self) -> bool {
        true
    }

    fn on_before_dismiss(&mut self, _: &mut Window, _: &mut Context<Self>) -> DismissDecision {
        // Only Create Thread / Cancel (and ⏎ / ␛, which route through them) may
        // close the dialog; clicking outside must not.
        DismissDecision::Dismiss(self.dismissed_intentionally)
    }
}

impl NewThreadDialog {
    fn field_row(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
        h_flex()
            .w_full()
            .justify_between()
            .gap_4()
            .child(Label::new(label).color(Color::Muted))
            .child(control)
    }

    fn worktree_dropdown(&self, window: &mut Window, cx: &mut Context<Self>) -> DropdownMenu {
        let current = self.effective_worktree_mode(cx);
        let dialog = cx.entity().downgrade();
        let existing = self.existing_worktrees.clone();
        let menu = ContextMenu::build(window, cx, move |mut menu, _window, _cx| {
            let dialog_new = dialog.clone();
            let dialog_current = dialog.clone();
            menu = menu
                .entry("New worktree", None, move |_window, cx| {
                    dialog_new
                        .update(cx, |dialog, cx| {
                            dialog.set_worktree_mode(WorktreeMode::New, cx)
                        })
                        .ok();
                })
                .entry("Current worktree", None, move |_window, cx| {
                    dialog_current
                        .update(cx, |dialog, cx| {
                            dialog.set_worktree_mode(WorktreeMode::Current, cx)
                        })
                        .ok();
                });
            for (path, name) in &existing {
                let dialog = dialog.clone();
                let path = path.clone();
                menu = menu.entry(name.clone(), None, move |_window, cx| {
                    let path = path.clone();
                    dialog
                        .update(cx, |dialog, cx| {
                            dialog.set_worktree_mode(WorktreeMode::Existing(path), cx)
                        })
                        .ok();
                });
            }
            menu
        });
        let label = match &current {
            WorktreeMode::Existing(path) => self
                .existing_worktrees
                .iter()
                .find(|(candidate, _)| candidate == path)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| current.label()),
            _ => current.label(),
        };
        DropdownMenu::new("new-thread-worktree", label, menu)
    }

    fn agent_dropdown(&self, window: &mut Window, cx: &mut Context<Self>) -> DropdownMenu {
        let current_label = self
            .config(cx)
            .map(|config| config.agent.label())
            .unwrap_or_else(|| Agent::NativeAgent.label());
        let choices = self
            .panel
            .upgrade()
            .map(|panel| panel.read(cx).available_agent_choices(cx))
            .unwrap_or_default();
        let panel = self.panel.clone();
        let menu = ContextMenu::build(window, cx, move |mut menu, _window, _cx| {
            for choice in &choices {
                let panel = panel.clone();
                let choice = choice.clone();
                menu = menu.entry(choice.label(), None, move |_window, cx| {
                    let choice = choice.clone();
                    panel
                        .update(cx, |panel, cx| panel.set_remembered_agent(choice, cx))
                        .ok();
                });
            }
            menu
        });
        DropdownMenu::new("new-thread-agent", current_label, menu)
    }

    fn branch_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = self
            .branch
            .clone()
            .unwrap_or_else(|| SharedString::from("Default branch (detached HEAD)"));
        let trigger = Button::new("new-thread-branch-trigger", label)
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .end_icon(
                Icon::new(IconName::ChevronDown)
                    .color(Color::Muted)
                    .size(IconSize::XSmall),
            );

        let Some(panel) = self.panel.upgrade() else {
            return trigger.into_any_element();
        };
        let workspace = panel.read(cx).workspace_handle();
        let repository = panel.read(cx).active_repository(cx);
        let selected = self.branch.clone();
        let dialog = cx.entity().downgrade();

        PopoverMenu::new("new-thread-branch")
            .trigger(trigger)
            .menu(move |window, cx| {
                let dialog = dialog.clone();
                let on_select: SelectBranchCallback = Arc::new(move |branch, _window, cx| {
                    let name = SharedString::from(branch.name().to_string());
                    dialog
                        .update(cx, |dialog, cx| dialog.set_branch(Some(name.clone()), cx))
                        .ok();
                });
                Some(select_popover(
                    workspace.clone(),
                    repository.clone(),
                    selected.clone(),
                    on_select,
                    window,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn model_control(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_name = self
            .model_selector
            .read(cx)
            .delegate
            .active_model(cx)
            .map(|model| model.model.name().0)
            .unwrap_or_else(|| SharedString::from("Select a Model"));
        let color = if self.model_menu_handle.is_deployed() {
            Color::Accent
        } else {
            Color::Muted
        };
        let tooltip =
            Tooltip::element(move |_window, _cx| Label::new("Select a model").into_any_element());

        PickerPopoverMenu::new(
            self.model_selector.clone(),
            Button::new("new-thread-model", model_name)
                .label_size(LabelSize::Small)
                .color(color)
                .end_icon(
                    Icon::new(IconName::ChevronDown)
                        .color(color)
                        .size(IconSize::XSmall),
                ),
            tooltip,
            gpui::Anchor::TopRight,
            cx,
        )
        .with_handle(self.model_menu_handle.clone())
        .render(window, cx)
    }
}

impl Render for NewThreadDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let worktree_visible = self.worktree_field_visible(cx);
        let branch_editable = self.branch_editable(cx);
        let model_visible = self.model_field_visible(cx);

        v_flex()
            .key_context("NewThreadDialog")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                this.create_thread(window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| this.cancel(window, cx)))
            .elevation_3(cx)
            .w(rems(34.))
            .p_4()
            .gap_3()
            .child(Label::new("New Agent Thread").size(LabelSize::Large))
            .child(
                Label::new(
                    "Configure where the thread runs — its worktree and branch — \
                     which agent executes it, and the model. These settings are \
                     remembered for next time.",
                )
                .color(Color::Muted),
            )
            .when(worktree_visible, |this| {
                this.child(Self::field_row(
                    "Worktree",
                    self.worktree_dropdown(window, cx),
                ))
                .when(branch_editable, |this| {
                    this.child(Self::field_row("Branch", self.branch_control(cx)))
                })
            })
            .child(Self::field_row("Agent", self.agent_dropdown(window, cx)))
            .when(model_visible, |this| {
                this.child(Self::field_row("Model", self.model_control(window, cx)))
            })
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_1()
                    .child(Button::new("cancel", "Cancel").on_click(cx.listener(
                        |this, _, window, cx| this.cancel(window, cx),
                    )))
                    .child(
                        Button::new("create-thread", "Create Thread")
                            .style(ButtonStyle::Filled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.create_thread(window, cx)),
                            ),
                    ),
            )
    }
}
