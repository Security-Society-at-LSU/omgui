use crate::platform::profile_actions::is_unc;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_app::Application;
use omgui_harness_api::SessionState;
use sha2::{Digest, Sha256};
use omgui_core_api::schema::native_attr;
use omgui_core_api::{ElementKind, Op, Value, attr};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::{
    ActionKind, Axis, Bar, Button, ButtonAction, ButtonCondition, Config, ConfigStore, HiddenStack, Layout, Origin, Place, Profile, ProfileStore, Tile, WindowTab,
};
use omgui_settings_api::theme::valid_control_id;
use omgui_util_api::error::Errc;
use serde::{Deserialize, Serialize};

use crate::runtime::Lease;
use crate::appearance::ThemeDraft;
use crate::configuration::load_config;
use crate::configuration::preferences;
use omgui_theme::api::ThemeService;
use omgui_napi::{Operation, config_edit, invalid as invalid_arg, invalid_if, operation_error};

mod plans;
use plans::{ButtonPlans, Plan, PlanSpec, Workspace};

#[async_trait::async_trait]
impl omgui_napi::Resource for ButtonPlans {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Plans }

    async fn shutdown(&self) -> napi::Result<()> {
        self.close_all();
        Ok(())
    }
}

const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PLAN_ID: usize = 32;
const MAX_CONTROL_ID: usize = 128;
const MAX_NAME_BYTES: usize = 256;
const MAX_TOOLTIP_BYTES: usize = 512;
const MAX_LAYOUT_DEPTH: usize = 64;
const MAX_LAYOUT_TILES: usize = 64;

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum ProfileResult {
    Created { created_slug: String, snapshot: ProfilesSnapshot },
    Exported { path: String, warnings: Vec<String> },
    Imported { slug: String, warnings: Vec<String>, snapshot: ProfilesSnapshot },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfilesSnapshot {
    active_slug: String,
    profiles: Vec<ProfileRow>,
    active: Option<ActiveProfileView>,
    active_error: Option<String>,
    notices: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileRow {
    slug: String,
    name: String,
    is_active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveProfileView {
    slug: String,
    name: String,
    origin: Origin,
    layout: LayoutDto,
    bars: Vec<Bar>,
    buttons: Vec<DesktopButton>,
    revisions: Revisions,
}

#[derive(Serialize)]
struct Revisions {
    layout: String,
    controls: String,
}

impl Revisions {
    fn of(profile: &Profile) -> Self {
        Self { layout: section_revision(&profile.layout), controls: section_revision(&(&profile.buttons, &profile.bars)) }
    }
}

fn section_revision(section: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(section).expect("profile sections serialize as JSON");
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct DesktopStack(#[serde(with = "HiddenStackDto")] HiddenStack);

#[derive(Serialize, Deserialize)]
#[serde(remote = "HiddenStack", rename_all = "camelCase", deny_unknown_fields)]
struct HiddenStackDto {
    tabs: Vec<String>,
    #[serde(default)]
    active: usize,
    beside: String,
    #[serde(default)]
    beside_end: Option<String>,
    axis: Axis,
    after: bool,
    ratio: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct DesktopWindow(#[serde(with = "WindowTabDto")] WindowTab);

#[derive(Serialize, Deserialize)]
#[serde(remote = "WindowTab", deny_unknown_fields)]
struct WindowTabDto {
    tab: String,
    width: f32,
    height: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutDto {
    main: Tile,
    #[serde(default)]
    hidden: Vec<DesktopStack>,
    #[serde(default)]
    windows: Vec<DesktopWindow>,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct DesktopButton(#[serde(with = "ButtonDto")] Button);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Button", rename_all = "camelCase", deny_unknown_fields)]
struct ButtonDto {
    id: String,
    label: String,
    icon: Option<String>,
    tooltip: Option<String>,
    keys: Option<String>,
    icon_only: bool,
    actions: Vec<ButtonAction>,
    legacy: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateProfileInput {
    name: String,
    source_slug: String,
    chat_first_preview: bool,
    #[serde(default)]
    layout: Option<LayoutDto>,
    #[serde(default)]
    controls: Option<ControlsInput>,
    #[serde(default)]
    appearance: Option<ThemeDraft>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlsInput {
    buttons: Vec<DesktopButton>,
    bars: Vec<BarInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveProfileInput {
    slug: String,
    #[serde(default)]
    layout: Option<LayoutEdit>,
    #[serde(default)]
    controls: Option<ControlsEdit>,
    #[serde(default)]
    appearance: Option<ThemeDraft>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutEdit {
    revision: String,
    value: LayoutDto,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlsEdit {
    revision: String,
    buttons: Vec<DesktopButton>,
    bars: Vec<BarInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BarInput {
    id: String,
    place: Place,
    buttons: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparedButton {
    id: String,
    origin: Origin,
    actions: Vec<ButtonAction>,
    shell_cwd: Option<String>,
}

fn check_slug(slug: &str) -> Result<()> {
    invalid_if(!ProfileStore::valid_profile_slug(slug), "Invalid profile slug")
}

fn check_control_id(id: &str, kind: &str) -> Result<()> {
    if id.len() <= MAX_CONTROL_ID && valid_control_id(id) {
        Ok(())
    } else {
        Err(invalid_arg(format!("Invalid {kind} ID: use lowercase letters, digits, and hyphens")))
    }
}

fn check_text<'a>(value: &'a str, max_bytes: usize, label: &str) -> Result<&'a str> {
    if value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(invalid_arg(format!("{label} is invalid or exceeds {max_bytes} bytes")));
    }
    Ok(value)
}

fn check_name(name: &str) -> Result<&str> {
    let trimmed = name.trim();
    invalid_if(trimmed.is_empty(), "Enter a non-empty name")?;
    check_text(trimmed, MAX_NAME_BYTES, "Name")
}

fn decode_json<T: serde::de::DeserializeOwned>(json: &str, what: &str) -> Result<T> {
    decode_bounded(json, MAX_INPUT_BYTES, what)
}

fn decode_bounded<T: serde::de::DeserializeOwned>(json: &str, max_bytes: usize, what: &str) -> Result<T> {
    if json.len() > max_bytes {
        return Err(invalid_arg(format!("{what} exceeds maximum size")));
    }
    serde_json::from_str(json).map_err(|e| invalid_arg(format!("Invalid {what}: {e}")))
}

fn encode_json<T: Serialize>(value: &T, what: &str) -> Result<String> {
    serde_json::to_string(value).operation(what)
}

impl From<Layout> for LayoutDto {
    fn from(layout: Layout) -> Self {
        Self {
            main: layout.main,
            hidden: layout.hidden.into_iter().map(DesktopStack).collect(),
            windows: layout.windows.into_iter().map(DesktopWindow).collect(),
        }
    }
}

fn check_tab(value: &str) -> Result<()> {
    invalid_if(value.chars().all(|c| c.is_whitespace() || c == '\u{feff}'), "Invalid layout tab ID")?;
    check_text(value, MAX_NAME_BYTES, "Layout tab ID").map(drop)
}

fn validate_tabs(tabs: &[String], active: usize, count: &mut usize) -> Result<()> {
    invalid_if(active >= tabs.len(), "Invalid layout pane")?;
    *count += tabs.len();
    invalid_if(*count > MAX_LAYOUT_TILES, "Layout has too many tiles")?;
    tabs.iter().try_for_each(|tab| check_tab(tab))
}

fn validate_layout(layout: &Layout, valid_ratio: fn(f32) -> bool) -> Result<()> {
    let mut count = layout.windows.len();
    let mut pending = vec![(&layout.main, 0)];
    while let Some((tile, depth)) = pending.pop() {
        invalid_if(depth >= MAX_LAYOUT_DEPTH, "Layout is too deeply nested")?;
        match tile {
            Tile::Split { ratio, a, b, .. } => {
                invalid_if(!valid_ratio(*ratio), "Invalid layout split ratio")?;
                pending.push((b, depth + 1));
                pending.push((a, depth + 1));
            }
            Tile::Stack { tabs, active } => validate_tabs(tabs, *active, &mut count)?,
        }
    }
    invalid_if(layout.hidden.len() > MAX_LAYOUT_TILES || layout.windows.len() > MAX_LAYOUT_TILES,
        "Layout has too many hidden or detached tiles")?;
    for stack in &layout.hidden {
        validate_tabs(&stack.tabs, stack.active, &mut count)?;
        check_tab(&stack.beside)?;
        if let Some(end) = &stack.beside_end {
            check_text(end, MAX_NAME_BYTES, "Hidden anchor end tab ID")?;
        }
        invalid_if(!valid_ratio(stack.ratio), "Invalid hidden layout ratio")?;
    }
    for win in &layout.windows {
        check_tab(&win.tab)?;
        invalid_if(!win.width.is_finite() || !win.height.is_finite() || win.width <= 0.0 || win.height <= 0.0,
            "Invalid window dimensions")?;
    }
    Ok(())
}

fn convert_layout(dto: LayoutDto) -> Result<Layout> {
    let layout = Layout {
        main: dto.main,
        hidden: dto.hidden.into_iter().map(|stack| stack.0).collect(),
        windows: dto.windows.into_iter().map(|window| window.0).collect(),
    };
    validate_layout(&layout, |ratio| (0.05..=0.95).contains(&ratio))?;
    Ok(layout)
}

fn load_profile_or_seed(store: &ProfileStore, config: &Config, slug: &str) -> Result<(Profile, Vec<String>, bool)> {
    check_slug(slug)?;
    match store.load_with_warnings(slug) {
        Ok((profile, warnings)) => {
            validate_layout(&profile.layout, |ratio| ratio > 0.0 && ratio < 1.0)?;
            Ok((profile, warnings, true))
        }
        Err(err) if err.code == Errc::NotFound && slug == "default" => Ok((store.seed(config), Vec::new(), false)),
        Err(err) => Err(operation_error("Load profile", err)),
    }
}

fn ensure_profile_for_edit(store: &ProfileStore, config: &Config, slug: &str) -> Result<Profile> {
    let (profile, _, exists) = load_profile_or_seed(store, config, slug)?;
    if !exists {
        store.save(slug, &profile).operation("Seed default profile")?;
    }
    Ok(profile)
}

fn snapshot_locked(data_dir: &Path, store: &ProfileStore) -> Result<ProfilesSnapshot> {
    let config = load_config(data_dir)?;
    if config.profile.len() > ProfileStore::MAX_SLUG_LEN {
        return Err(invalid_arg(format!(
            "Active profile ID exceeds {} characters. Set profile = \"default\" in {} and refresh profiles to see recovery instructions.",
            ProfileStore::MAX_SLUG_LEN, ConfigStore::in_dir(data_dir).path().display()
        )));
    }
    check_slug(&config.profile)?;
    let loaded = load_profile_or_seed(store, &config, &config.profile);
    let active_slug = config.profile;
    let known = loaded.as_ref().ok().and_then(|(profile, _, exists)| exists.then_some((active_slug.as_str(), profile.name.as_str())));
    let (mut rows, mut notices) = store.list_with_warnings(known);
    if known.is_none() && let Err(index) = rows.binary_search_by(|(slug, _)| slug.cmp(&active_slug)) {
        let name = loaded.as_ref().map_or(&active_slug, |(profile, ..)| &profile.name);
        rows.insert(index, (active_slug.clone(), name.clone()));
    }
    let (active, active_error) = match loaded {
        Ok((mut profile, warnings, _)) => {
            let revisions = Revisions::of(&profile);
            notices.extend(warnings);
            notices.extend(profile.validate_controls());
            let view = ActiveProfileView {
                slug: active_slug.clone(),
                name: profile.name,
                origin: profile.origin,
                layout: profile.layout.into(),
                bars: profile.bars,
                buttons: profile.buttons.into_iter().map(DesktopButton).collect(),
                revisions,
            };
            (Some(view), None)
        }
        Err(err) => (None, Some(err.reason)),
    };
    let profiles = rows.into_iter().map(|(slug, name)| ProfileRow {
        is_active: slug == active_slug,
        slug,
        name,
    }).collect();
    Ok(ProfilesSnapshot { active_slug, profiles, active, active_error, notices })
}

async fn with_profiles(
    data_dir: String,
    run: impl FnOnce(&Path, &ProfileStore) -> Result<String> + Send + 'static,
) -> Result<String> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let dir = lease.data_dir();
        run(dir, &ProfileStore::new(dir.join("profiles")))
    }).await
}

async fn change_profiles(
    data_dir: String,
    change: impl FnOnce(&Path, &ProfileStore, &Config) -> Result<()> + Send + 'static,
) -> Result<String> {
    with_profiles(data_dir, move |dir, store| {
        change(dir, store, &load_config(dir)?)?;
        encode_json(&snapshot_locked(dir, store)?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_snapshot(data_dir: String) -> Result<String> {
    with_profiles(data_dir, |dir, store| {
        encode_json(&snapshot_locked(dir, store)?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_switch(data_dir: String, slug: String) -> Result<String> {
    check_slug(&slug)?;
    change_profiles(data_dir, move |data_dir, store, config| {
        load_profile_or_seed(store, config, &slug)?;
        preferences::set_active_profile(data_dir, &slug)
    }).await
}

#[napi]
pub(crate) async fn profiles_create(data_dir: String, input: String) -> Result<String> {
    let input: CreateProfileInput = decode_bounded(&input, MAX_SAVE_BYTES, "create profile request")?;
    let name = check_name(&input.name)?.to_owned();
    check_slug(&input.source_slug)?;
    let requested_layout = input.layout.map(convert_layout).transpose()?;
    with_profiles(data_dir, move |data_dir, store| {
        let mut source = ensure_profile_for_edit(store, &load_config(data_dir)?, &input.source_slug)?;
        if input.chat_first_preview {
            source.chat_first = true;
            source.layout = Layout {
                windows: std::mem::take(&mut source.layout.windows),
                ..Layout::chat_first()
            };
        } else if let Some(layout) = requested_layout {
            source.layout = layout;
        }
        if let Some(ControlsInput { buttons, bars }) = input.controls {
            let (buttons, bars) = validate_controls_input(&source, buttons, bars)?;
            source.replace_controls(buttons, bars);
        }
        let mut created_slug = String::new();
        write_with_theme(data_dir, input.appearance, source, |source| {
            created_slug = store.create_from(&name, source, &input.source_slug)?;
            Ok(())
        })?;
        let snapshot = snapshot_locked(data_dir, store)?;
        encode_json(&ProfileResult::Created { created_slug, snapshot }, "Serialize created profile")
    }).await
}

#[napi]
pub(crate) async fn profiles_rename(data_dir: String, slug: String, name: String) -> Result<String> {
    check_slug(&slug)?;
    let name = check_name(&name)?.to_owned();
    change_profiles(data_dir, move |_, store, config| {
        let mut profile = ensure_profile_for_edit(store, config, &slug)?;
        profile.name = name;
        store.save(&slug, &profile).operation("Rename profile")
    }).await
}

#[napi]
pub(crate) async fn profiles_delete(data_dir: String, slug: String) -> Result<String> {
    check_slug(&slug)?;
    change_profiles(data_dir, move |_, store, config| {
        store.delete(&slug, &config.profile).operation("Delete profile")
    }).await
}

#[napi]
pub(crate) async fn profiles_save(data_dir: String, input: String) -> Result<String> {
    let input: SaveProfileInput = decode_bounded(&input, MAX_SAVE_BYTES, "profile changes")?;
    check_slug(&input.slug)?;
    invalid_if(input.layout.is_none() && input.controls.is_none() && input.appearance.is_none(), "Choose something to save")?;
    let layout = input.layout.map(|edit| Ok::<_, Error>((edit.revision, convert_layout(edit.value)?))).transpose()?;
    change_profiles(data_dir, move |data_dir, store, config| {
        invalid_if(input.slug != config.profile, "The active profile changed. Review it before saving.")?;
        let (mut profile, _, _) = load_profile_or_seed(store, config, &input.slug)?;
        let current = Revisions::of(&profile);
        if let Some((revision, layout)) = layout {
            omgui_napi::fail_if(revision != current.layout,
                "The saved layout changed since it was loaded. Review it, then save again.")?;
            profile.layout = layout;
        }
        if let Some(edit) = input.controls {
            omgui_napi::fail_if(edit.revision != current.controls,
                "The profile's buttons changed since they were loaded. Review them, then save again.")?;
            let (buttons, bars) = validate_controls_input(&profile, edit.buttons, edit.bars)?;
            profile.replace_controls(buttons, bars);
        }
        write_with_theme(data_dir, input.appearance, profile, |profile| store.save(&input.slug, profile))
    }).await
}

fn write_with_theme(
    data_dir: &Path, appearance: Option<ThemeDraft>, mut profile: Profile,
    write: impl FnOnce(&Profile) -> omgui_util_api::error::Result<()>,
) -> Result<()> {
    let Some(ThemeDraft { target, commands }) = appearance else { return write(&profile).operation("Save profile") };
    let _edit = config_edit();
    ThemeService::new(data_dir, &omgui_settings::app::ThemePreferences).save_with(&target, commands, |appearance| {
        profile.appearance = appearance;
        write(&profile)
    }).map_err(|e| Error::from_reason(e.message))
}

#[napi]
pub(crate) async fn profiles_export(data_dir: String, slug: String, dest_path: String) -> Result<String> {
    check_slug(&slug)?;
    invalid_if(!Path::new(&dest_path).is_absolute(), "Choose an absolute destination path")?;
    with_profiles(data_dir, move |data_dir, store| {
        let profile = ensure_profile_for_edit(store, &load_config(data_dir)?, &slug)?;
        let warnings = store.export_snapshot(&slug, &profile, Path::new(&dest_path)).operation("Export profile")?;
        encode_json(&ProfileResult::Exported { path: dest_path, warnings }, "Serialize profile export")
    }).await
}

#[napi]
pub(crate) async fn profiles_import(data_dir: String, src_path: String) -> Result<String> {
    invalid_if(!Path::new(&src_path).is_absolute(), "Choose an absolute profile archive path")?;
    with_profiles(data_dir, move |data_dir, store| {
        let (slug, warnings) = store.import(Path::new(&src_path)).operation("Import profile")?;
        let snapshot = snapshot_locked(data_dir, store)?;
        encode_json(&ProfileResult::Imported { slug, warnings, snapshot }, "Serialize profile import")
    }).await
}

#[napi]
pub(crate) async fn profiles_active_folder(data_dir: String) -> Result<String> {
    with_profiles(data_dir, move |data_dir, store| {
        let config = load_config(data_dir)?;
        ensure_profile_for_edit(store, &config, &config.profile)?;
        let dir = store.dir(&config.profile);
        let meta = std::fs::symlink_metadata(&dir).operation("Locate profile folder")?;
        omgui_napi::fail_if(meta.file_type().is_symlink() || !meta.is_dir(), "Active profile folder is unsafe or missing")?;
        dir.into_os_string()
            .into_string()
            .map_err(|_| Error::from_reason("Profile folder path is not valid UTF-8"))
    }).await
}

fn validate_button_input(mut button: Button) -> Result<Button> {
    check_control_id(&button.id, "button")?;
    button.label = check_name(&button.label)?.to_owned();
    let optional = |value: Option<String>, limit, name| {
        value.as_deref().map(str::trim).filter(|s| !s.is_empty())
            .map(|s| check_text(s, limit, name).map(str::to_owned)).transpose()
    };
    button.icon = optional(button.icon, MAX_CONTROL_ID, "Icon")?;
    button.tooltip = optional(button.tooltip, MAX_TOOLTIP_BYTES, "Tooltip")?;
    button.keys = optional(button.keys, MAX_CONTROL_ID, "Shortcut keys")?;
    if button.legacy.is_some() {
        return Err(invalid_arg("Legacy buttons must be recreated as actions"));
    }
    omgui_settings::app::validate_button(&button).map_err(invalid_arg)?;
    Ok(button)
}

fn as_shown(button: &Button) -> Button {
    let trimmed = |value: &Option<String>| value.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let label = button.label.trim();
    Button {
        label: if label.is_empty() { &button.id } else { label }.to_owned(),
        icon: trimmed(&button.icon),
        tooltip: trimmed(&button.tooltip),
        keys: trimmed(&button.keys),
        ..button.clone()
    }
}

fn validate_controls_input(stored: &Profile, buttons: Vec<DesktopButton>, bars: Vec<BarInput>) -> Result<(Vec<Button>, Vec<Bar>)> {
    let known: Vec<_> = stored.buttons.iter().map(as_shown).collect();
    let buttons = buttons.into_iter().map(|DesktopButton(button)| {
        match known.iter().position(|shown| *shown == as_shown(&button)) {
            Some(index) => Ok(stored.buttons[index].clone()),
            None => validate_button_input(button),
        }
    }).collect::<Result<Vec<_>>>()?;
    let mut ids = HashSet::new();
    for button in &buttons {
        if !ids.insert(button.id.as_str()) {
            return Err(invalid_arg(format!("Duplicate button ID `{}`", button.id)));
        }
    }
    let mut shown = stored.clone();
    shown.validate_controls();
    let hidden = |id: &str| stored.bars.iter().any(|bar| bar.id == id) && !shown.bars.iter().any(|bar| bar.id == id);
    let mut bar_ids = HashSet::new();
    for bar in &bars {
        check_control_id(&bar.id, "bar")?;
        if hidden(&bar.id) || !bar_ids.insert(bar.id.as_str()) {
            return Err(invalid_arg(format!("A bar with ID `{}` already exists", bar.id)));
        }
        if let Some(missing) = bar.buttons.iter().find(|id| !ids.contains(id.as_str())) {
            return Err(invalid_arg(format!("Bar `{}` uses missing button `{missing}`", bar.id)));
        }
    }
    let bars = bars.into_iter().map(|BarInput { id, place, buttons }| Bar { id, place, buttons }).collect();
    Ok((buttons, bars))
}

fn check_plan_id(plan: &str) -> Result<()> {
    invalid_if(plan.len() != MAX_PLAN_ID || !plan.bytes().all(|byte| byte.is_ascii_hexdigit()), "Invalid button run")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonContext {
    session: Option<String>,
    project: Option<String>,
}

fn check_button_context(context: &ButtonContext) -> Result<()> {
    if let Some(session) = &context.session {
        omgui_napi::validate_session_id(session)?;
    }
    if let Some(project) = &context.project
        && !crate::configuration::notes::valid_project(project)
    {
        return Err(invalid_arg("Invalid project name"));
    }
    Ok(())
}

fn canonical_workspace(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || is_unc(path) {
        return None;
    }
    let cwd = omgui_exec::paths::canonicalize(path).ok()?;
    if is_unc(&cwd) {
        return None;
    }
    cwd.is_dir().then_some(cwd)
}

fn native_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

struct TrustedWorkspace {
    cwd: PathBuf,
    source: Workspace,
    project: Option<String>,
}

#[derive(Default)]
struct TrustedContext {
    workspace: Option<TrustedWorkspace>,
    project: Option<String>,
}

fn local_node(app: &Application, data_dir: &Path) -> Option<String> {
    if !app.node().is_empty() {
        return Some(app.node().to_owned());
    }
    let (identity, _) = omgui_trust::load_app_identity(data_dir).ok()?;
    Some(identity.public_key().to_string())
}

fn locally_created(app: &Application, session: &str, local_node: &str) -> bool {
    let journal = match app.library().live(session) {
        Some(live) => live.journal,
        None => match app.library().store().open(session) {
            Ok(journal) => std::sync::Arc::new(journal),
            Err(_) => return false,
        },
    };
    let Ok(mut patches) = journal.patches(1) else {
        return false;
    };
    let Some(Ok(patch)) = patches.next() else {
        return false;
    };
    if patch.seq != 1 {
        return false;
    }
    let Op::Insert { kind: ElementKind::Session, attrs, .. } = patch.op else {
        return false;
    };
    let field = |name: &str| attrs.get(name).and_then(Value::as_str);
    field(attr::ID) == Some(session) && field(attr::NODE) == Some(local_node)
}

fn session_workspace(data_dir: &Path, app: Option<&Application>, session: &str) -> Option<TrustedWorkspace> {
    let app = app?;
    let local_node = local_node(app, data_dir)?;
    let dom = app.library().load(session).ok()?;
    let root = dom.root()?;
    if root.str_attr(attr::ID) != Some(session) || root.str_attr(attr::NODE) != Some(local_node.as_str()) {
        return None;
    }
    for lifecycle in [attr::PARENT_SESSION, attr::PARENT_CALL, attr::DELEGATED_ACCESS, attr::DELEGATION_DETACHED] {
        if root.attr(lifecycle).is_some() {
            return None;
        }
    }
    if root.attr(native_attr::OMP_ENTRY).is_some() || !locally_created(app, session, &local_node) {
        return None;
    }
    let cwd = canonical_workspace(Path::new(root.str_attr(attr::CWD)?))?;
    let project = root.str_attr(attr::PROJECT)
        .filter(|project| !project.trim().is_empty())
        .map(str::to_owned);
    Some(TrustedWorkspace { cwd, source: Workspace::Session { id: session.to_owned() }, project })
}

fn trusted_context(
    data_dir: &Path,
    app: Option<&Application>,
    context: &ButtonContext,
) -> Result<TrustedContext> {
    if let Some(session) = context.session.as_deref() {
        let workspace = session_workspace(data_dir, app, session);
        let project = workspace.as_ref().and_then(|workspace| workspace.project.clone());
        return Ok(TrustedContext { workspace, project });
    }
    let Some(project) = context.project.as_deref() else {
        return Ok(TrustedContext::default());
    };
    let store = FileSettingsStore::in_data_dir(data_dir);
    if !store.has_project(project).operation("Find project")? {
        return Ok(TrustedContext::default());
    }
    let settings = store.load(project).operation("Read project")?;
    let workspace = settings.folder
        .and_then(|folder| canonical_workspace(&folder))
        .map(|cwd| TrustedWorkspace {
            cwd,
            source: Workspace::Project { name: project.to_owned() },
            project: Some(project.to_owned()),
        });
    Ok(TrustedContext { workspace, project: Some(project.to_owned()) })
}

fn profile_for_plan(data_dir: &Path, slug: &str) -> Result<Profile> {
    let config = load_config(data_dir)?;
    if config.profile != slug {
        return Err(Error::from_reason(format!("Profile `{slug}` is not active")));
    }
    let store = ProfileStore::new(data_dir.join("profiles"));
    let (profile, _, _) = load_profile_or_seed(&store, &config, slug)?;
    Ok(profile)
}

fn button_digest(button: &Button) -> [u8; 32] {
    let bytes = serde_json::to_vec(button).expect("buttons serialize as JSON");
    Sha256::digest(bytes).into()
}

struct Conditions {
    session: bool,
    project: bool,
    busy: bool,
}

impl Conditions {
    fn matches(&self, condition: ButtonCondition) -> bool {
        match condition {
            ButtonCondition::Session => self.session,
            ButtonCondition::NoSession => !self.session,
            ButtonCondition::Project => self.project,
            ButtonCondition::NoProject => !self.project,
            ButtonCondition::Busy => self.busy,
            ButtonCondition::Idle => !self.busy,
        }
    }
}

fn imported_policy_violation(action: &ButtonAction) -> Option<String> {
    let command = match action.kind {
        ActionKind::Command => std::borrow::Cow::Borrowed(action.value.as_str()),
        ActionKind::Open => std::borrow::Cow::Owned(format!("tab.{}", action.value)),
        ActionKind::Theme => std::borrow::Cow::Owned(format!("theme.{}", action.value)),
        ActionKind::Profile => std::borrow::Cow::Owned(format!("profile.{}", action.value)),
        _ => return None,
    };
    (command != "tab.diff").then(|| format!("Command `{command}` is not allowed for imported profiles."))
}

fn prepare_button(
    data_dir: &Path,
    app: Option<&Application>,
    plans: &ButtonPlans,
    slug: &str,
    id: &str,
    context: &ButtonContext,
) -> Result<PreparedButton> {
    let profile = profile_for_plan(data_dir, slug)?;
    let button = profile.buttons.into_iter().find(|button| button.id == id)
        .ok_or_else(|| Error::from_reason(format!("Button `{id}` does not exist")))?;
    if button.legacy.is_some() {
        return Err(invalid_arg("Legacy buttons cannot run. Recreate this button as actions."));
    }
    let trusted = trusted_context(data_dir, app, context)?;
    let workspace = trusted.workspace;
    let session = workspace.as_ref().and_then(|workspace| match &workspace.source {
        Workspace::Session { id } => Some(id),
        Workspace::Project { .. } => None,
    });
    let conditions = Conditions {
        session: session.is_some(),
        project: trusted.project.is_some(),
        busy: session.and_then(|id| app?.binding(id)).is_some_and(|binding| {
            matches!(binding.state(), SessionState::Running | SessionState::Waiting)
        }),
    };
    let digest = button_digest(&button);
    let mut actions = button.actions;
    actions.retain_mut(|action| action.when.take().is_none_or(|when| conditions.matches(when)));
    let origin = profile.origin;
    if origin == Origin::Imported {
        for action in &actions {
            if let Some(violation) = imported_policy_violation(action) {
                return Err(Error::from_reason(violation));
            }
        }
    }
    let commands: Vec<_> = actions.iter().map(|action| {
        (action.kind == ActionKind::Shell).then(|| action.value.clone())
    }).collect();
    if commands.iter().any(Option::is_some) && workspace.is_none() {
        return Err(Error::from_reason(
            "Running a button shell needs an active local session or a project folder",
        ));
    }
    let shell_cwd = workspace.as_ref().map(|workspace| native_display(&workspace.cwd));
    let (plan_id, _) = plans.insert(PlanSpec {
        profile: slug.to_owned(),
        button: button.id,
        digest,
        origin: origin.clone(),
        cwd: workspace.as_ref().map(|workspace| workspace.cwd.clone()),
        workspace: workspace.map(|workspace| workspace.source),
        commands,
        ttl: plans::PLAN_TTL,
    }).map_err(Error::from_reason)?;
    Ok(PreparedButton { id: plan_id, origin, actions, shell_cwd })
}

fn validate_plan(data_dir: &Path, app: Option<&Application>, plan: &Plan) -> Result<PathBuf> {
    let revoked = || Error::from_reason("This button run is no longer current; run the button again");
    let config = load_config(data_dir)?;
    if config.profile != plan.profile {
        return Err(revoked());
    }
    let store = ProfileStore::new(data_dir.join("profiles"));
    let (profile, _, _) = load_profile_or_seed(&store, &config, &plan.profile)
        .map_err(|_| revoked())?;
    if profile.origin != plan.origin {
        return Err(revoked());
    }
    let button = profile.buttons.iter().find(|button| button.id == plan.button)
        .ok_or_else(revoked)?;
    if button_digest(button) != plan.digest {
        return Err(revoked());
    }
    let Some(expected) = &plan.cwd else {
        return Err(revoked());
    };
    let cwd = match &plan.workspace {
        Some(Workspace::Session { id }) => {
            session_workspace(data_dir, app, id).ok_or_else(revoked)?.cwd
        }
        Some(Workspace::Project { name }) => {
            let store = FileSettingsStore::in_data_dir(data_dir);
            let folder = store.load(name).map_err(|_| revoked())?.folder.ok_or_else(revoked)?;
            canonical_workspace(&folder).ok_or_else(revoked)?
        }
        None => return Err(revoked()),
    };
    if &cwd != expected {
        return Err(revoked());
    }
    Ok(cwd)
}

#[napi]
pub(crate) async fn profiles_prepare_button(
    data_dir: String,
    slug: String,
    id: String,
    context_json: String,
) -> Result<String> {
    check_slug(&slug)?;
    check_control_id(&id, "button")?;
    let context: ButtonContext = decode_json(&context_json, "button context")?;
    check_button_context(&context)?;
    let lease = Lease::acquire(data_dir).await?;
    let plans = lease.state().resource::<ButtonPlans>();
    let dir = lease.data_dir().to_owned();
    lease.history(move |app| {
        let prepared = prepare_button(&dir, app.map(AsRef::as_ref), &plans, &slug, &id, &context)?;
        encode_json(&prepared, "Serialize button run")
    }).await
}

#[napi]
pub(crate) async fn profiles_run_button_shell(
    data_dir: String,
    plan_id: String,
    index: u32,
) -> Result<Option<String>> {
    check_plan_id(&plan_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let plans = lease.state().resource::<ButtonPlans>();
    let plan = plans.get(&plan_id).map_err(Error::from_reason)?;
    if plan.is_cancelled() {
        plans.finish(&plan_id);
        return Err(Error::from_reason("This button run has stopped; run the button again"));
    }
    let command = plan.claim(index as usize).map_err(Error::from_reason)?;
    let dir = lease.data_dir().to_owned();
    let checked = Arc::clone(&plan);
    let cwd = match lease.history(move |app| validate_plan(&dir, app.map(AsRef::as_ref), &checked)).await {
        Ok(cwd) => cwd,
        Err(error) => {
            plan.fail();
            plans.finish(&plan_id);
            return Err(error);
        }
    };
    if plan.is_cancelled() {
        plan.release();
        plans.finish(&plan_id);
        return Err(Error::from_reason("This button run has stopped; run the button again"));
    }
    match super::process::run_cancellable(cwd, command, plan.cancel_receiver()).await {
        Ok(line) => {
            plan.release();
            Ok(line)
        }
        Err(error) => {
            plan.fail();
            plans.finish(&plan_id);
            Err(Error::from_reason(error))
        }
    }
}

#[napi]
pub(crate) async fn profiles_finish_button(data_dir: String, plan_id: String) -> Result<()> {
    check_plan_id(&plan_id)?;
    let lease = Lease::acquire(data_dir).await?;
    lease.state().resource::<ButtonPlans>().finish(&plan_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use omgui_fs::testing::fixture_dir;

    use serde_json::json;

    use crate::runtime::test_host::{expect_invalid, expect_message, response, session_root, with_local, with_workspace};

    fn insert_session(
        app: &Application, cwd: &Path, id: &str, recorded_id: &str, node: &str, access: Option<&str>,
    ) -> Arc<omgui_bus::SessionWriter> {
        let writer = app.library().create(id).unwrap().writer;
        let cwd = (attr::CWD, cwd.to_string_lossy().into_owned().into());
        let delegated = access.map(|mode| (attr::DELEGATED_ACCESS, Value::from(mode)));
        let root = session_root(recorded_id, "omp", node, 1, [cwd].into_iter().chain(delegated));
        writer.commit_if_revision(0, root).unwrap();
        writer
    }

    #[test]
    fn only_locally_created_sessions_authorize_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let app = Application::open_local(dir.path().into(), omgui_bus_api::NodeKey([1; 32]), "local-node".into()).unwrap();
        let cwd = fixture_dir(dir.path().join("work"));
        let canonical = canonical_workspace(&cwd).unwrap();

        insert_session(&app, &cwd, "local", "local", "local-node", None);
        let trusted = session_workspace(dir.path(), Some(&app), "local").expect("a local session is trusted");
        assert_eq!(trusted.cwd, canonical);

        let writer = insert_session(&app, &cwd, "imported", "native-id", "", None);
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit_if_revision(1, omgui_core_api::Draft::set(root, attr::ID, "imported")).unwrap();
        writer.commit_if_revision(2, omgui_core_api::Draft::set(root, attr::NODE, "local-node")).unwrap();
        assert!(session_workspace(dir.path(), Some(&app), "imported").is_none());

        insert_session(&app, &cwd, "delegated", "delegated", "local-node", Some("read"));
        assert!(session_workspace(dir.path(), Some(&app), "delegated").is_none());

        assert!(session_workspace(dir.path(), Some(&app), "missing").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn unc_workspace_paths_are_rejected() {
        assert!(canonical_workspace(Path::new(r"\\server\share")).is_none());
        assert!(canonical_workspace(Path::new(r"\\?\C:\Windows")).is_none());
    }

    fn open_button(id: &str) -> Button {
        Button {
            id: id.to_owned(), label: id.to_owned(), icon: None, tooltip: None, keys: None,
            icon_only: false, legacy: None,
            actions: vec![ButtonAction { kind: ActionKind::Open, value: "files".into(), key: None, when: None }],
        }
    }

    fn controls_edit(snapshot: &serde_json::Value, buttons: serde_json::Value, bars: serde_json::Value) -> serde_json::Value {
        json!({"revision": snapshot["active"]["revisions"]["controls"], "buttons": buttons, "bars": bars})
    }

    fn layout_edit(snapshot: &serde_json::Value, value: &serde_json::Value) -> serde_json::Value {
        json!({"revision": snapshot["active"]["revisions"]["layout"], "value": value})
    }

    async fn save_controls(dir: &str, buttons: serde_json::Value, bars: serde_json::Value) -> Result<String> {
        let snapshot = response(profiles_snapshot(dir.into()).await);
        let slug = &snapshot["activeSlug"];
        profiles_save(dir.into(), json!({"slug": slug, "controls": controls_edit(&snapshot, buttons, bars)}).to_string()).await
    }

    fn files_button(id: &str) -> serde_json::Value {
        json!({"id": id, "label": id, "iconOnly": false, "actions": [{"kind": "open", "value": "files"}]})
    }

    #[tokio::test]
    async fn one_save_writes_layout_and_ordered_controls_together() {
        with_workspace(async |dir| {
            let before = response(profiles_snapshot(dir.into()).await);
            assert!(!Path::new(dir).join("profiles").exists(), "reading never writes");
            let layout = json!({"main": {"tabs": ["files"], "active": 0}, "hidden": [], "windows": []});
            let bars = json!([{"id": "second", "place": "tile", "buttons": ["b", "a"]}, {"id": "first", "place": "topbar", "buttons": []}]);
            let saved = response(profiles_save(dir.into(), json!({
                "slug": "default", "layout": layout_edit(&before, &layout),
                "controls": controls_edit(&before, json!([files_button("b"), files_button("a")]), bars.clone()),
            }).to_string()).await);
            assert_eq!(saved["active"]["layout"], layout);
            assert_eq!(saved["active"]["bars"], bars);
            let ids: Vec<_> = saved["active"]["buttons"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["b", "a"]);
            assert_eq!(response(profiles_snapshot(dir.into()).await), saved);
        }).await;
    }

    #[tokio::test]
    async fn a_stale_section_leaves_the_whole_profile_untouched() {
        with_workspace(async |dir| {
            let first = response(save_controls(dir, json!([files_button("a")]), json!([])).await);
            let layout = json!({"main": {"tabs": ["files"], "active": 0}});
            let second = response(profiles_save(dir.into(), json!({"slug": "default", "layout": layout_edit(&first, &layout)}).to_string()).await);
            assert_eq!(second["active"]["revisions"]["controls"], first["active"]["revisions"]["controls"]);
            let third = response(save_controls(dir, json!([files_button("b")]), json!([])).await);
            let file = Path::new(dir).join("profiles/default/profile.toml");
            let bytes = fs::read(&file).unwrap();
            let save = |layout_from: &serde_json::Value, controls_from: &serde_json::Value| profiles_save(dir.into(), json!({
                "slug": "default", "layout": layout_edit(layout_from, &json!({"main": {"tabs": ["chat"], "active": 0}})),
                "controls": controls_edit(controls_from, json!([]), json!([])),
            }).to_string());
            expect_message(save(&first, &third).await, "The saved layout changed since it was loaded");
            expect_message(save(&third, &first).await, "The profile's buttons changed since they were loaded");
            assert_eq!(fs::read(&file).unwrap(), bytes);
            save(&third, &third).await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn an_appearance_draft_saves_with_the_rest_or_not_at_all() {
        with_workspace(async |dir| {
            let before = response(save_controls(dir, json!([files_button("a")]), json!([])).await);
            let themes = omgui_theme::api::ThemeService::new(Path::new(dir), &omgui_settings::app::ThemePreferences);
            let theme = || themes.read(false, None).unwrap();
            let target = json!(theme().target);
            let accent = |value: &str| json!({"target": target, "commands": [{"kind": "override", "key": "color.accent", "value": value}]});
            let request = |appearance: serde_json::Value, slug: &str| json!({
                "slug": slug, "appearance": appearance, "controls": controls_edit(&before, json!([files_button("b")]), json!([])),
            });
            let file = Path::new(dir).join("profiles/default/profile.toml");
            let bytes = fs::read(&file).unwrap();
            expect_message(profiles_save(dir.into(), request(accent("not a color"), "default").to_string()).await, "Invalid theme override");
            assert_eq!(fs::read(&file).unwrap(), bytes);

            let copy = json!({"name": "Copy", "sourceSlug": "default", "chatFirstPreview": false, "appearance": accent("#654321"),
                "controls": {"buttons": [files_button("c")], "bars": []}});
            let created = response(profiles_create(dir.into(), copy.to_string()).await);
            assert_eq!((created["createdSlug"].as_str(), fs::read(&file).unwrap()), (Some("copy"), bytes), "saving as leaves the source alone");
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let copied = store.load("copy").unwrap();
            assert_eq!(copied.buttons, [open_button("c")]);
            assert!(copied.appearance.overrides.to_string().contains("#654321"));

            let saved = response(profiles_save(dir.into(), request(accent("#123456"), "default").to_string()).await);
            assert_eq!(saved["active"]["buttons"][0]["id"], "b");
            assert_eq!(theme().overrides["color.accent"], "#123456");
            let stale = json!({"slug": "default", "appearance": accent("#abcdef")});
            expect_message(profiles_save(dir.into(), stale.to_string()).await, "The theme changed");
            assert_eq!(theme().overrides["color.accent"], "#123456");
        }).await;
    }

    #[tokio::test]
    async fn theme_edits_and_renames_do_not_make_a_pending_save_stale() {
        with_workspace(async |dir| {
            let before = response(save_controls(dir, json!([files_button("a")]), json!([])).await);
            let themes = omgui_theme::api::ThemeService::new(Path::new(dir), &omgui_settings::app::ThemePreferences);
            let target = themes.read(false, None).unwrap().target.unwrap();
            themes.edit(&target, omgui_theme::api::ThemeCommand::Override { key: "color.accent".into(), value: Some("#123456".into()) }).unwrap();
            let after = response(profiles_rename(dir.into(), "default".into(), "Renamed".into()).await);
            assert_eq!(after["active"]["revisions"], before["active"]["revisions"]);
            let edit = json!({"slug": "default", "controls": controls_edit(&before, json!([files_button("b")]), json!([]))});
            profiles_save(dir.into(), edit.to_string()).await.unwrap();
            let stored = ProfileStore::new(Path::new(dir).join("profiles")).load("default").unwrap();
            assert_eq!(stored.name, "Renamed");
            assert!(stored.appearance.overrides.to_string().contains("#123456"));
        }).await;
    }

    #[tokio::test]
    async fn saving_shown_controls_keeps_legacy_and_hidden_entries() {
        with_workspace(async |dir| {
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let legacy = Button { id: "old".into(), label: "Old".into(), legacy: Some("shell()".into()), ..Default::default() };
            let twin = Button { label: "Hidden twin".into(), ..open_button("a") };
            let dangling = Bar { id: "dangling".into(), place: Place::Topbar, buttons: vec!["gone".into()] };
            store.save("default", &Profile {
                buttons: vec![open_button("a"), twin.clone(), legacy.clone()], bars: vec![dangling.clone()], ..Default::default()
            }).unwrap();
            let shown = response(profiles_snapshot(dir.into()).await);
            let saved = response(save_controls(dir, shown["active"]["buttons"].clone(), shown["active"]["bars"].clone()).await);
            assert_eq!(saved["active"]["buttons"], shown["active"]["buttons"]);
            let stored = store.load("default").unwrap();
            assert_eq!(stored.buttons, [open_button("a"), legacy, twin]);
            assert_eq!(stored.bars, [dangling]);

            let top = json!([{"id": "dangling", "place": "topbar", "buttons": []}]);
            expect_invalid(save_controls(dir, shown["active"]["buttons"].clone(), top).await);
            let mut changed = shown["active"]["buttons"].clone();
            changed[1]["legacy"] = json!("shell('other')");
            expect_invalid(save_controls(dir, changed, json!([])).await);
            assert_eq!(store.load("default").unwrap(), stored);
        }).await;
    }

    #[tokio::test]
    async fn moving_a_bar_keeps_stored_button_text_the_renderer_trims() {
        with_workspace(async |dir| {
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let legacy = Button { id: "old".into(), label: " Old ".into(), legacy: Some("shell()".into()), ..Default::default() };
            let padded = Button { tooltip: Some("  ".into()), label: " ".into(), ..open_button("a") };
            let stored = [legacy, padded];
            store.save("default", &Profile { buttons: stored.to_vec(), ..Default::default() }).unwrap();
            let shown = json!([
                {"id": "old", "label": "Old", "iconOnly": false, "actions": [], "legacy": "shell()"}, files_button("a"),
            ]);
            save_controls(dir, shown, json!([{"id": "top", "place": "topbar", "buttons": ["old"]}])).await.unwrap();
            let saved = store.load("default").unwrap();
            assert_eq!(saved.buttons, stored);
            assert_eq!(saved.bars.len(), 1);
        }).await;
    }

    #[tokio::test]
    async fn inconsistent_controls_are_rejected_before_anything_is_written() {
        with_workspace(async |dir| {
            let bar = |id: &str, buttons: &[&str]| json!({"id": id, "place": "topbar", "buttons": buttons});
            for (buttons, bars) in [
                (json!([files_button("a"), files_button("a")]), json!([])),
                (json!([files_button("a")]), json!([bar("top", &["b"])])),
                (json!([]), json!([bar("top", &[]), bar("top", &[])])),
                (json!([]), json!([bar("Bad", &[])])),
            ] {
                expect_invalid(save_controls(dir, buttons, bars).await);
            }
            expect_invalid(profiles_save(dir.into(), json!({"slug": "default"}).to_string()).await);
            assert!(!Path::new(dir).join("profiles").exists());
        }).await;
    }

    #[test]
    fn button_input_accepts_only_actions() {
        let mut dto = open_button("run");
        for invalid in [
            json!({"id":"run","label":"Run","actions":[]}),
            json!({"id":"run","label":"Run","actions":[],"iconOnly":false,"legacyKey":"bad"}),
        ] {
            assert!(serde_json::from_value::<DesktopButton>(invalid).is_err());
        }
        dto.label = " Run ".into();
        dto.icon = Some(" ".into());
        let button = validate_button_input(dto.clone()).unwrap();
        assert_eq!((button.label.as_str(), button.icon, button.actions), ("Run", None, open_button("run").actions));
        dto.actions.clear();
        assert!(validate_button_input(dto.clone()).is_err());
        dto.legacy = Some("print(1)".into());
        assert!(validate_button_input(dto).is_err());
    }

    #[test]
    fn digest_binds_the_whole_button_including_guards() {
        let mut button = open_button("a");
        let digest = button_digest(&button);
        assert_eq!(digest, button_digest(&open_button("a")));
        assert_ne!(digest, button_digest(&open_button("b")));
        button.actions[0].when = Some(ButtonCondition::Busy);
        assert_ne!(digest, button_digest(&button));
        let guarded = button_digest(&button);
        button.actions[0].value.push('x');
        assert_ne!(guarded, button_digest(&button));
    }

    #[test]
    fn guards_use_independent_host_conditions() {
        use ButtonCondition::*;
        for session in [false, true] {
            for project in [false, true] {
                for busy in [false, true] {
                    let state = Conditions { session, project, busy };
                    assert_eq!([Session, NoSession, Project, NoProject, Busy, Idle].map(|c| state.matches(c)),
                        [session, !session, project, !project, busy, !busy]);
                }
            }
        }
    }

    #[tokio::test]
    async fn imported_guards_filter_before_planning_and_legacy_never_runs() {
        with_workspace(async |dir| {
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let mut button = open_button("run");
            button.actions = serde_json::from_value(json!([
                {"kind":"shell", "value":"echo no", "when":"session"},
                {"kind":"notify", "value":"offline", "when":"no-session"},
                {"kind":"notify", "value":"unknown", "when":"project"},
                {"kind":"copy", "value":"ok", "when":"no-project"}
            ])).unwrap();
            let legacy = Button { id: "old".into(), label: "Old".into(), legacy: Some("shell()".into()), ..Default::default() };
            store.save("default", &Profile { origin: Origin::Imported, buttons: vec![button, legacy], ..Default::default() }).unwrap();
            let prepare = |id: &str| profiles_prepare_button(dir.into(), "default".into(), id.into(),
                json!({"session":"missing", "project":"fake"}).to_string());
            let prepared = response(prepare("run").await);
            assert_eq!(prepared["origin"], "imported");
            assert_eq!(prepared["actions"], json!([{"kind":"notify","value":"offline"},{"kind":"copy","value":"ok"}]));
            expect_message(prepare("old").await, "Legacy");
        }).await;
    }

    #[test]
    fn layouts_from_the_renderer_are_bounded() {
        let stack = |tabs: &[&str]| Tile::Stack { tabs: tabs.iter().map(|s| (*s).to_owned()).collect(), active: 0 };
        let layout = |main: Tile| LayoutDto { main, hidden: Vec::new(), windows: Vec::new() };
        assert!(convert_layout(layout(stack(&["chat"]))).is_ok());
        assert!(convert_layout(layout(stack(&[]))).is_err(), "empty pane");
        let split = Tile::Split { split: Axis::Row, ratio: 0.99, a: Box::new(stack(&["a"])), b: Box::new(stack(&["b"])) };
        assert!(convert_layout(layout(split)).is_err(), "ratio past the Electron limit");
        let many: Vec<String> = (0..=MAX_LAYOUT_TILES).map(|n| format!("t{n}")).collect();
        assert!(convert_layout(layout(stack(&["\u{feff}"]))).is_err());
        let mut full = layout(Tile::Stack { tabs: many[1..].to_vec(), active: 0 });
        full.windows.push(DesktopWindow(WindowTab { tab: "files".into(), width: 800.0, height: 600.0 }));
        assert!(convert_layout(full).is_err(), "detached tabs also use the tile budget");
        let crowded = Tile::Stack { tabs: many, active: 0 };
        assert!(convert_layout(layout(crowded)).is_err(), "too many tabs");
    }

    #[tokio::test]
    async fn invalid_saved_layouts_allow_recovery_but_cannot_be_activated() {
        with_workspace(async |dir| {
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let mut profile = Profile::default();
            profile.layout.main = Tile::Stack { tabs: vec!["chat".into()], active: 5 };
            store.save("broken", &profile).unwrap();
            assert!(profiles_switch(dir.into(), "broken".into()).await.is_err());
            assert_eq!(response(profiles_snapshot(dir.into()).await)["activeSlug"], "default");

            store.save("default", &profile).unwrap();
            let snapshot = response(profiles_snapshot(dir.into()).await);
            assert!(snapshot["active"].is_null());
            assert!(snapshot["activeError"].as_str().unwrap().contains("Invalid layout pane"));
            store.save("working", &Profile::default()).unwrap();
            let switched = response(profiles_switch(dir.into(), "working".into()).await);
            assert_eq!(switched["active"]["slug"], "working");
            assert_eq!(store.load("default").unwrap().layout, profile.layout);
        }).await;
    }

    #[test]
    fn overlong_active_profile_reports_how_to_recover_without_changing_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::in_dir(dir.path());
        let legacy = "a".repeat(129);
        store.edit(|config| config.profile = legacy.clone()).unwrap();
        let error = snapshot_locked(dir.path(), &ProfileStore::new(dir.path().join("profiles"))).err().unwrap();
        assert!(error.reason.contains("config.toml") && error.reason.contains("default"));
        assert_eq!(ConfigStore::in_dir(dir.path()).load().unwrap().profile, legacy);
    }

    #[tokio::test]
    async fn long_profile_names_round_trip_and_legacy_folders_can_be_recovered() {
        with_workspace(async |dir| {
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let name = "A".repeat(129);
            let legacy = name.to_ascii_lowercase();
            fs::create_dir_all(store.dir(&legacy)).unwrap();
            let original = "name = 'Legacy'\n";
            fs::write(store.path(&legacy), original).unwrap();

            let request = json!({"name": name, "sourceSlug": "default", "chatFirstPreview": false});
            let created = response(profiles_create(dir.into(), request.to_string()).await);
            let slug = created["createdSlug"].as_str().unwrap();
            assert_eq!(slug, "a".repeat(128));
            let snapshot = response(profiles_snapshot(dir.into()).await);
            assert_eq!(snapshot, created["snapshot"]);
            assert_eq!(snapshot["activeSlug"], "default");
            assert_eq!(snapshot["profiles"].as_array().unwrap().len(), 2);
            assert_eq!(snapshot["profiles"][0]["slug"], slug);
            assert_eq!(snapshot["profiles"][0]["name"], name);
            let notice = snapshot["notices"][0].as_str().unwrap();
            assert!(notice.contains("Rename") && notice.contains(&legacy));
            assert_eq!(fs::read_to_string(store.path(&legacy)).unwrap(), original);

            fs::rename(store.dir(&legacy), store.dir("work-1")).unwrap();
            let switched = response(profiles_switch(dir.into(), "work-1".into()).await);
            assert_eq!(switched["active"]["name"], "Legacy");
            assert_eq!(switched["notices"], json!([]));
            assert_eq!(store.load(slug).unwrap().name, name);
        }).await;
    }

    #[tokio::test]
    async fn profile_edits_survive_an_archive_round_trip_without_replacing_the_active_profile() {
        with_workspace(async |dir| {
            let initial = response(profiles_snapshot(dir.into()).await);
            assert_eq!(initial["active"]["slug"], "default");
            assert!(!Path::new(dir).join("profiles").exists(), "reading never writes");
            let create = json!({"name": "Desk", "sourceSlug": "default", "chatFirstPreview": false});
            let created = response(profiles_create(dir.into(), create.to_string()).await);
            assert_eq!(created["createdSlug"], "desk");
            assert_eq!(created["snapshot"]["activeSlug"], "default");
            profiles_switch(dir.into(), "desk".into()).await.unwrap();
            let renamed = response(profiles_rename(dir.into(), "desk".into(), "  Work Desk  ".into()).await);
            assert_eq!(renamed["active"]["name"], "Work Desk");
            let folder = PathBuf::from(profiles_active_folder(dir.into()).await.unwrap());
            assert_eq!(folder, Path::new(dir).join("profiles").join("desk"));
            assert!(folder.join("profile.toml").is_file());
            expect_message(profiles_delete(dir.into(), "desk".into()).await, "is active");

            let layout = json!({
                "main": {"split": "row", "ratio": 0.5, "a": {"tabs": ["chat"]}, "b": {"tabs": ["files"]}},
                "hidden": [{"tabs": ["diff"], "beside": "chat", "besideEnd": "files", "axis": "column", "after": true, "ratio": 0.25}],
                "windows": [{"tab": "terminal", "width": 800, "height": 600}]
            });
            let file = folder.join("profile.toml");
            let before = fs::read(&file).unwrap();
            let save = |slug: &str, value: &serde_json::Value| profiles_save(dir.into(),
                json!({"slug": slug, "layout": layout_edit(&renamed, value)}).to_string());
            let stale = save("default", &layout).await.unwrap_err();
            assert!(stale.reason.contains("active profile changed"));
            for (field, value) in [("unknown", json!(true)), ("width", json!(0))] {
                let mut invalid = layout.clone();
                invalid["windows"][0][field] = value;
                expect_invalid(save("desk", &invalid).await);
            }
            assert_eq!(fs::read(file).unwrap(), before);
            let saved = response(save("desk", &layout).await);
            assert_eq!(saved["active"]["layout"]["hidden"][0]["besideEnd"], "files");
            assert_eq!(saved["active"]["layout"]["windows"][0]["tab"], "terminal");
            let path = Path::new(dir).join("desk.omgui-profile");
            let exported = response(profiles_export(dir.into(), "desk".into(), native_display(&path)).await);
            let imported = response(profiles_import(dir.into(), exported["path"].as_str().unwrap().into()).await);
            assert_eq!(imported["snapshot"]["activeSlug"], "desk");
            assert_eq!(imported["snapshot"]["active"]["origin"], "local");
            let slug = imported["slug"].as_str().unwrap();
            let switched = response(profiles_switch(dir.into(), slug.into()).await);
            assert_eq!(switched["active"]["origin"], "imported");
            assert_eq!(switched["active"]["name"], "Work Desk");
            assert_eq!(switched["active"]["layout"], saved["active"]["layout"]);
            let deleted = response(profiles_delete(dir.into(), "desk".into()).await);
            assert!(!folder.exists());
            assert_eq!(deleted["profiles"].as_array().unwrap().iter().filter(|row| row["isActive"] == true).count(), 1);
            let original = response(profiles_switch(dir.into(), "default".into()).await);
            assert_eq!(original["active"], initial["active"]);
        }).await;
    }

    #[tokio::test]
    async fn button_approval_uses_native_context_and_expires_on_edit_or_finish() {
        with_local(async |dir, app| {
            let cwd = fixture_dir(omgui_exec::paths::canonicalize(dir).unwrap().join("work"));
            insert_session(&app, &cwd, "local", "local", app.node(), None);
            let mut buttons = json!([{"id": "inspect", "label": "Inspect", "iconOnly": false, "actions": [
                    {"kind":"notify", "value":"local", "when":"session"},
                    {"kind":"copy", "value":"idle", "when":"idle"},
                    {"kind":"notify", "value":"busy", "when":"busy"},
                    {"kind":"shell", "value":"echo approved"}
            ]}]);
            save_controls(dir, buttons.clone(), json!([])).await.unwrap();
            let prepare = |session: &str| {
                let context = json!({"session": session, "project": null});
                profiles_prepare_button(dir.into(), "default".into(), "inspect".into(), context.to_string())
            };
            let missing = prepare("missing").await.unwrap_err();
            assert!(missing.reason.contains("needs an active local session"), "unknown sessions cannot authorize a shell");
            let prepared = response(prepare("local").await);
            assert_eq!(prepared["shellCwd"], native_display(&cwd));
            assert_eq!(prepared["actions"], json!([
                {"kind": "notify", "value": "local"}, {"kind": "copy", "value": "idle"},
                {"kind": "shell", "value": "echo approved"}
            ]));
            let id = prepared["id"].as_str().unwrap();
            expect_message(prepare("local").await, "already running");
            expect_message(profiles_run_button_shell(dir.into(), id.into(), 0).await, "not a prepared shell command");
            profiles_finish_button(dir.into(), id.into()).await.unwrap();
            expect_message(profiles_run_button_shell(dir.into(), id.into(), 2).await, "no longer waiting");

            let pending = response(prepare("local").await);
            let pending_id = pending["id"].as_str().unwrap();
            buttons[0]["actions"] = json!([{"kind":"notify", "value":"changed"}]);
            save_controls(dir, buttons, json!([])).await.unwrap();
            expect_message(profiles_run_button_shell(dir.into(), pending_id.into(), 2).await, "no longer current");
            let updated = response(prepare("local").await);
            assert_eq!(updated["actions"], json!([{"kind": "notify", "value": "changed"}]));
        }).await;
    }

    #[derive(Deserialize)]
    struct PolicyCase {
        kind: ActionKind,
        value: String,
        allowed: bool,
    }

    fn expected_imported_command(kind: ActionKind, value: &str) -> String {
        match kind {
            ActionKind::Command => value.to_owned(),
            ActionKind::Open => format!("tab.{value}"),
            ActionKind::Theme => format!("theme.{value}"),
            ActionKind::Profile => format!("profile.{value}"),
            _ => unreachable!("non-command action must be allowed"),
        }
    }

    fn button_with(id: &str, actions: Vec<ButtonAction>) -> Button {
        Button {
            id: id.to_owned(), label: id.to_owned(), icon: None, tooltip: None, keys: None,
            icon_only: false, legacy: None, actions,
        }
    }

    fn assert_empty_plans(plans: &ButtonPlans, button: &str) {
        let dummy = |name: String| PlanSpec {
            profile: "default".into(),
            button: name,
            digest: [0; 32],
            origin: Origin::Local,
            cwd: None,
            workspace: None,
            commands: Vec::new(),
            ttl: plans::PLAN_TTL,
        };
        plans.insert(dummy(button.to_owned())).expect("rejected button must not be stored");
        for index in 1..plans::MAX_PLANS {
            plans.insert(dummy(format!("slot-{index}"))).expect("plan store must be empty after rejection");
        }
    }

    fn action(kind: ActionKind, value: &str, when: Option<ButtonCondition>) -> ButtonAction {
        ButtonAction { kind, value: value.to_owned(), key: None, when }
    }

    #[test]
    fn imported_policy_matches_shared_fixture() {
        let cases: Vec<PolicyCase> = serde_json::from_str(
            include_str!("../../../features/profiles/shared/fixtures/imported-policy.json"),
        ).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let item = action(case.kind, &case.value, None);
            let violation = imported_policy_violation(&item);
            if case.allowed {
                assert!(violation.is_none(), "{:?} {:?} should be allowed, got {violation:?}", case.kind, case.value);
            } else {
                let command = expected_imported_command(case.kind, &case.value);
                assert_eq!(
                    violation.as_deref(),
                    Some(format!("Command `{command}` is not allowed for imported profiles.").as_str()),
                    "{:?} {:?}", case.kind, case.value,
                );
            }
        }
    }

    #[tokio::test]
    async fn imported_prepare_enforces_policy_without_storing_plans_and_keeps_local_unaffected() {
        with_local(async |dir, app| {
            let cwd = fixture_dir(omgui_exec::paths::canonicalize(dir).unwrap().join("work"));
            insert_session(&app, &cwd, "local", "local", app.node(), None);
            let store = ProfileStore::new(Path::new(dir).join("profiles"));
            let context = ButtonContext { session: Some("local".into()), project: None };

            let blocked_actions = vec![
                action(ActionKind::Shell, "echo no", None),
                action(ActionKind::Command, "session.new", None),
            ];
            let buttons = vec![
                button_with("blocked", blocked_actions.clone()),
                button_with("allowed-both", vec![
                    action(ActionKind::Command, "tab.diff", None),
                    action(ActionKind::Open, "diff", None),
                ]),
                button_with("allowed-effects", vec![
                    action(ActionKind::Shell, "echo ok", None),
                    action(ActionKind::Notify, "done", None),
                    action(ActionKind::Copy, "text", None),
                ]),
                button_with("guard-filtered", vec![
                    action(ActionKind::Command, "session.new", Some(ButtonCondition::NoSession)),
                    action(ActionKind::Open, "diff", Some(ButtonCondition::Session)),
                ]),
                button_with("guard-active", vec![
                    action(ActionKind::Command, "session.new", Some(ButtonCondition::Session)),
                    action(ActionKind::Open, "diff", Some(ButtonCondition::NoSession)),
                ]),
            ];
            store.save("default", &Profile { origin: Origin::Imported, buttons, ..Default::default() }).unwrap();

            let plans = ButtonPlans::default();
            let err = prepare_button(Path::new(dir), Some(&app), &plans, "default", "blocked", &context).err().unwrap();
            assert_eq!(err.reason, "Command `session.new` is not allowed for imported profiles.");
            assert_empty_plans(&plans, "blocked");

            let plans = ButtonPlans::default();
            let allowed_both = prepare_button(Path::new(dir), Some(&app), &plans, "default", "allowed-both", &context).unwrap();
            assert_eq!(allowed_both.origin, Origin::Imported);
            assert_eq!(allowed_both.actions, vec![
                action(ActionKind::Command, "tab.diff", None),
                action(ActionKind::Open, "diff", None),
            ]);

            let plans = ButtonPlans::default();
            let allowed_effects = prepare_button(Path::new(dir), Some(&app), &plans, "default", "allowed-effects", &context).unwrap();
            assert_eq!(allowed_effects.origin, Origin::Imported);
            assert_eq!(allowed_effects.actions.len(), 3);

            let plans = ButtonPlans::default();
            let filtered = prepare_button(Path::new(dir), Some(&app), &plans, "default", "guard-filtered", &context).unwrap();
            assert_eq!(filtered.actions, vec![action(ActionKind::Open, "diff", None)]);

            let plans = ButtonPlans::default();
            let err = prepare_button(Path::new(dir), Some(&app), &plans, "default", "guard-active", &context).err().unwrap();
            assert_eq!(err.reason, "Command `session.new` is not allowed for imported profiles.");
            assert_empty_plans(&plans, "guard-active");

            let local_actions = vec![
                action(ActionKind::Shell, "echo ok", None),
                action(ActionKind::Command, "session.new", None),
                action(ActionKind::Command, "TAB.DIFF", None),
                action(ActionKind::Open, "files", None),
                action(ActionKind::Theme, "dark", None),
                action(ActionKind::Profile, "work", None),
            ];
            store.save("default", &Profile {
                origin: Origin::Local,
                buttons: vec![button_with("local-all", local_actions.clone())],
                ..Default::default()
            }).unwrap();
            let plans = ButtonPlans::default();
            let local = prepare_button(Path::new(dir), Some(&app), &plans, "default", "local-all", &context).unwrap();
            assert_eq!(local.origin, Origin::Local);
            assert_eq!(local.actions, local_actions);
        }).await;
    }
}
