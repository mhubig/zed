//! The New Thread Dialog: a central modal for configuring and creating a new
//! agent thread (worktree, branch, agent, and — for the native agent — model).
//!
//! See `CONTEXT.md` and `docs/adr/0001-new-thread-dialog-and-cmd-n-behavior.md`
//! for the domain language and the rationale behind the changed `agent: new
//! thread` (⌘n) behavior.

use std::path::PathBuf;

use std::sync::Arc;

use fs::Fs;
use git_ui::branch_picker::{SelectBranchCallback, select_popover};
use gpui::{DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Subscription, WeakEntity};
use language_model::LanguageModelRegistry;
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

/// Where a new thread's git worktree comes from.
///
/// A git worktree is always checked out to exactly one branch, so the branch
/// choice is only meaningful for [`WorktreeMode::New`]; for the other modes the
/// branch is whatever is already checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeMode {
    /// Run the thread in the current worktree (no new worktree created).
    Current,
    /// Create a fresh git worktree for the thread.
    New,
    /// Switch to an existing git worktree at the given path.
    Existing(PathBuf),
}

/// What executes the thread. Broader than [`Agent`] because a Terminal is a
/// valid choice in the New Thread Dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewThreadAgent {
    Agent(Agent),
    Terminal,
}

impl NewThreadAgent {
    /// Whether the chosen agent is the native Zed agent, for which a model can
    /// be selected.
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

/// The resolved configuration for creating a new agent thread. Shared by the
/// `agent: new thread` action (⌘n, applied directly) and the New Thread Dialog
/// (⌘⇧n, reviewed before applying).
#[derive(Clone, Debug)]
pub struct NewThreadConfig {
    pub worktree_mode: WorktreeMode,
    /// The branch a [`WorktreeMode::New`] worktree is created on. `None` means a
    /// detached HEAD based on the default branch (e.g. `main`). Ignored for the
    /// other worktree modes.
    pub branch: Option<SharedString>,
    pub agent: NewThreadAgent,
    // The model is intentionally not part of this config: per the design, the
    // dialog's model picker auto-saves into the `default_model` setting, and
    // thread creation reads it from there. Carrying it here would be dead data.
}

/// The central modal for configuring and creating a new agent thread.
///
/// Stays open until the user confirms (Create Thread / ⏎) or cancels
/// (Cancel / ␛); clicking outside does not dismiss it. Field changes are saved
/// immediately into the existing persisted stores, so `agent: new thread` (⌘n)
/// and "Create Thread" produce the same result.
pub struct NewThreadDialog {
    panel: WeakEntity<AgentPanel>,
    focus_handle: FocusHandle,
    /// Registry-backed model picker that writes the `default_model` setting on
    /// selection. Shown only when the chosen agent is the native Zed agent.
    model_selector: Entity<LanguageModelSelector>,
    model_menu_handle: PopoverMenuHandle<LanguageModelSelector>,
    /// The branch chosen for a new worktree (transient, not persisted). `None`
    /// means a detached HEAD based on the current/default branch. Only relevant
    /// when the worktree mode is [`WorktreeMode::New`].
    branch: Option<SharedString>,
    /// A transient worktree-mode override for this dialog session. Used for
    /// [`WorktreeMode::Existing`], which is not persisted (unlike the New/Current
    /// default, which is stored in the `always_new_worktree` setting).
    worktree_override: Option<WorktreeMode>,
    /// Existing git worktrees offered in the worktree dropdown, fetched
    /// asynchronously when the dialog opens.
    existing_worktrees: Vec<(PathBuf, SharedString)>,
    /// Set when the user confirms or cancels, so [`ModalView::on_before_dismiss`]
    /// allows the dismissal. Otherwise dismissal (e.g. clicking outside) is blocked.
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
        // Re-render when the persisted settings (model, worktree default) or the
        // panel (selected agent) change, so the field labels stay current with
        // the auto-saved values.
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
                            let provider = model.provider_id().0.to_string();
                            let model_id = model.id().0.to_string();
                            let enable_thinking = model.supports_thinking();
                            let effort =
                                model.default_effort_level().map(|effort| effort.value.to_string());
                            update_settings_file(fs.clone(), cx, move |settings, _cx| {
                                settings.agent.get_or_insert_default().set_model(
                                    LanguageModelSelection {
                                        provider: LanguageModelProviderSetting(provider),
                                        model: model_id,
                                        enable_thinking,
                                        effort,
                                        speed: None,
                                    },
                                );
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

        // Fetch the existing git worktrees so they can be offered in the
        // worktree dropdown.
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

    /// Sets the branch for a newly created worktree (transient). `None` means a
    /// detached HEAD based on the current/default branch.
    pub(crate) fn set_branch(&mut self, branch: Option<SharedString>, cx: &mut Context<Self>) {
        self.branch = branch;
        cx.notify();
    }

    /// Applies a worktree-mode choice. `New`/`Current` are persisted into the
    /// `always_new_worktree` setting (and clear any transient override);
    /// `Existing` is a transient override for this dialog session only.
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

    /// The worktree mode in effect: a transient override if set, otherwise the
    /// persisted New/Current default from the panel's config.
    fn effective_worktree_mode(&self, cx: &App) -> WorktreeMode {
        self.worktree_override.clone().unwrap_or_else(|| {
            self.config(cx)
                .map(|config| config.worktree_mode)
                .unwrap_or(WorktreeMode::New)
        })
    }

    /// Creates a thread from the panel's currently remembered configuration and
    /// closes the dialog.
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

    /// The remembered configuration, read live from the panel.
    fn config(&self, cx: &App) -> Option<NewThreadConfig> {
        self.panel
            .upgrade()
            .map(|panel| panel.read(cx).new_thread_config(cx))
    }

    /// Worktree and branch only apply when the project has a git repository.
    pub(crate) fn worktree_field_visible(&self, cx: &App) -> bool {
        self.panel
            .upgrade()
            .is_some_and(|panel| panel.read(cx).project_has_git_repo(cx))
    }

    /// The model can only be chosen for the native Zed agent.
    pub(crate) fn model_field_visible(&self, cx: &App) -> bool {
        self.config(cx).is_some_and(|config| config.agent.is_native())
    }

    /// The branch is only editable when creating a new worktree; otherwise it
    /// reflects the worktree's already-checked-out branch read-only.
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
