use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use super::matcher::{MatchScope, Pool};
use super::*;
use crate::actor::app::WindowInfo;
use crate::common::config::LayoutMode;
use crate::layout_engine::systems::{Focus, WindowQuery};
use crate::layout_engine::{LayoutEvent, LayoutSystemKind, StartingLayout};
use crate::model::VirtualWorkspace;
use crate::model::virtual_workspace::WorkspaceTransferReason;
use crate::model::window_store::OwnedWindows;
use crate::sys::window_server::WindowServerId;

type Inventory<'a> = &'a [(&'a str, &'a [SpaceId])];

const LEGACY_V2: &str = r#"{"workspace_layouts":(map:{((901),(idx:3,version:1)):(configurations:{(width:1200,height:800):(idx:1,version:1)},active_size:(width:1200,height:800),last_saved:None),((901),(idx:1,version:1)):(configurations:{(width:1600,height:1000):(idx:2,version:1),(width:1200,height:800):(idx:1,version:1)},active_size:(width:1200,height:800),last_saved:Some((idx:1,version:1))),((901),(idx:2,version:1)):(configurations:{(width:1200,height:800):(idx:1,version:1)},active_size:(width:1200,height:800),last_saved:None),((901),(idx:4,version:1)):(configurations:{(width:1200,height:800):(idx:1,version:1)},active_size:(width:1200,height:800),last_saved:None)}),"schema_version":2,"floating":(floating_windows:[(pid:9,idx:3)],last_floating_focus:None),"floating_positions":(positions:{((901),(idx:1,version:1),(pid:9,idx:3)):(origin:(x:12.0,y:34.0),size:(width:400.0,height:300.0))}),"virtual_workspace_manager":(workspaces:[(value:None,version:0),(value:Some((name:"Main",space:(901),last_focused:Some((pid:9,idx:2)),layout_system:stack((inner:(tree:(map:(map:[(value:None,version:0),(value:Some((parent:None,prev_sibling:None,next_sibling:None,first_child:Some((idx:2,version:3)),last_child:Some((idx:3,version:1)))),version:1),(value:Some((parent:Some((idx:1,version:1)),prev_sibling:None,next_sibling:Some((idx:3,version:1)),first_child:None,last_child:None)),version:3),(value:Some((parent:Some((idx:1,version:1)),prev_sibling:Some((idx:2,version:3)),next_sibling:None,first_child:None,last_child:None)),version:1),(value:Some((parent:None,prev_sibling:None,next_sibling:None,first_child:Some((idx:6,version:3)),last_child:Some((idx:5,version:3)))),version:1),(value:Some((parent:Some((idx:4,version:1)),prev_sibling:Some((idx:6,version:3)),next_sibling:None,first_child:None,last_child:None)),version:3),(value:Some((parent:Some((idx:4,version:1)),prev_sibling:None,next_sibling:Some((idx:5,version:3)),first_child:None,last_child:None)),version:3)]),data:(selection:(nodes:[(value:None,version:0),(value:Some((selected_child:(idx:3,version:1),stop_here:false)),version:1),(value:None,version:0),(value:None,version:0),(value:Some((selected_child:(idx:6,version:3),stop_here:false)),version:1)]),layout:(info:[(value:None,version:0),(value:Some((size:0.0,total:1.0,kind:vertical_stack,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1),(value:Some((size:0.5,total:0.0,kind:horizontal,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:3),(value:Some((size:0.5,total:0.0,kind:horizontal,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1),(value:Some((size:0.0,total:2.0,kind:vertical_stack,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1),(value:Some((size:1.0,total:0.0,kind:horizontal,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:3),(value:Some((size:1.0,total:0.0,kind:horizontal,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:3)]),window:(windows:[(value:None,version:0),(value:None,version:0),(value:Some((pid:9,idx:1)),version:3),(value:Some((pid:9,idx:2)),version:1),(value:None,version:0),(value:Some((pid:9,idx:2)),version:3),(value:Some((pid:9,idx:1)),version:3)],window_nodes:{(pid:9,idx:1):([(layout:(idx:1,version:1),node:(idx:2,version:3)),(layout:(idx:2,version:1),node:(idx:6,version:3))]),(pid:9,idx:2):([(layout:(idx:1,version:1),node:(idx:3,version:1)),(layout:(idx:2,version:1),node:(idx:5,version:3))])}))),layout_roots:[(value:None,version:0),(value:Some((Some((idx:1,version:1)),"layout_root")),version:1),(value:Some((Some((idx:4,version:1)),"layout_root")),version:1)]),default_orientation:perpendicular)),layout_mode:stack)),version:1),(value:Some((name:"Development",space:(901),last_focused:None,layout_system:stack((inner:(tree:(map:(map:[(value:None,version:0),(value:Some((parent:None,prev_sibling:None,next_sibling:None,first_child:None,last_child:None)),version:1)]),data:(selection:(nodes:[(value:None,version:0)]),layout:(info:[(value:None,version:0),(value:Some((size:0.0,total:0.0,kind:vertical_stack,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1)]),window:(windows:[(value:None,version:0)],window_nodes:{}))),layout_roots:[(value:None,version:0),(value:Some((Some((idx:1,version:1)),"layout_root")),version:1)]),default_orientation:perpendicular)),layout_mode:stack)),version:1),(value:Some((name:"Communication",space:(901),last_focused:None,layout_system:stack((inner:(tree:(map:(map:[(value:None,version:0),(value:Some((parent:None,prev_sibling:None,next_sibling:None,first_child:None,last_child:None)),version:1)]),data:(selection:(nodes:[(value:None,version:0)]),layout:(info:[(value:None,version:0),(value:Some((size:0.0,total:0.0,kind:vertical_stack,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1)]),window:(windows:[(value:None,version:0)],window_nodes:{}))),layout_roots:[(value:None,version:0),(value:Some((Some((idx:1,version:1)),"layout_root")),version:1)]),default_orientation:perpendicular)),layout_mode:stack)),version:1),(value:Some((name:"Utilities",space:(901),last_focused:None,layout_system:stack((inner:(tree:(map:(map:[(value:None,version:0),(value:Some((parent:None,prev_sibling:None,next_sibling:None,first_child:None,last_child:None)),version:1)]),data:(selection:(nodes:[(value:None,version:0)]),layout:(info:[(value:None,version:0),(value:Some((size:0.0,total:0.0,kind:vertical_stack,last_ungrouped_kind:horizontal,is_fullscreen:false,is_fullscreen_within_gaps:false)),version:1)]),window:(windows:[(value:None,version:0)],window_nodes:{}))),layout_roots:[(value:None,version:0),(value:Some((Some((idx:1,version:1)),"layout_root")),version:1)]),default_orientation:perpendicular)),layout_mode:stack)),version:1)],workspaces_by_space:{(901):[(idx:1,version:1),(idx:2,version:1),(idx:3,version:1),(idx:4,version:1)]},active_workspace_per_space:{(901):(None,(idx:1,version:1))},workspace_counter:1),"space_display_map":{},"display_last_space":{},"persisted_windows":{(pid:9,idx:2):(window_server_id:Some(2),title:Some("WindowId { pid: 9, idx: 2 }"),width:400.0,height:300.0,app_id:Some("test.app")),(pid:9,idx:1):(window_server_id:Some(1),title:Some("WindowId { pid: 9, idx: 1 }"),width:400.0,height:300.0,app_id:Some("test.app")),(pid:9,idx:3):(window_server_id:Some(3),title:Some("WindowId { pid: 9, idx: 3 }"),width:400.0,height:300.0,app_id:Some("test.app"))},"saved_active_space":None}"#;

fn win(pid: pid_t, idx: u32) -> WindowId { WindowId::new(pid, idx) }

fn ws(
    engine: &LayoutEngine,
    windows: Windows<'_>,
    space: SpaceId,
    index: usize,
) -> VirtualWorkspaceId {
    engine.workspaces.reading(windows).workspace_ids(space)[index]
}

fn evidence(window: WindowId) -> WindowFingerprint {
    WindowFingerprint {
        window_server_id: Some(10_000 + window.idx.get()),
        title: Some(format!("window {}", window.idx.get())),
        width: 800.0,
        height: 600.0,
        app_id: Some(format!("com.example.app{}", window.pid)),
    }
}

fn live_state(window: WindowId) -> WindowState {
    let saved = evidence(window);
    let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(saved.width, saved.height));
    WindowState::from(WindowInfo {
        has_native_tabs: false,
        is_standard: true,
        is_root: true,
        is_minimized: false,
        is_resizable: true,
        min_size: None,
        max_size: None,
        title: saved.title.unwrap(),
        frame,
        sys_id: saved.window_server_id.map(WindowServerId::new),
        bundle_id: saved.app_id,
        path: None,
        ax_role: None,
        ax_subrole: None,
    })
}

fn fresh(
    settings: &VirtualWorkspaceSettings,
    spaces: &[(SpaceId, &str)],
) -> (LayoutEngine, OwnedWindows) {
    let mut engine = LayoutEngine::new(settings, &LayoutSettings::default());
    let mut store = OwnedWindows::default();
    let all: Vec<_> = spaces.iter().map(|(space, _)| *space).collect();
    engine
        .workspaces
        .ensure_visible_spaces(&mut store.view_mut(), &all, all.len(), |_| None);
    for (space, display) in spaces {
        let size = CGSize::new(1200.0, 800.0);
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::SpaceExposed(*space, size));
        engine.update_space_display(store.view(), *space, Some(*display));
    }
    (engine, store)
}

fn open(
    engine: &mut LayoutEngine,
    store: &mut WindowsMut<'_>,
    id: VirtualWorkspaceId,
    window: WindowId,
) {
    let space = engine
        .workspaces
        .reading(store.read())
        .workspace_space(id)
        .expect("a listed workspace has a Space");
    store.insert_manageable_window(window, live_state(window));
    assert!(engine.workspaces.assign_window_to_workspace(store, space, window, id));
    engine.add_window_to_layout(store.read(), space, window);
}

/// A file saved by a session with `windows` tiled on each Space's first workspace.
fn session(settings: &VirtualWorkspaceSettings, spaces: &[(SpaceId, &str, &[WindowId])]) -> String {
    let displays: Vec<_> = spaces.iter().map(|(space, display, _)| (*space, *display)).collect();
    let (mut engine, mut store) = fresh(settings, &displays);
    for (space, _, windows) in spaces {
        let id = ws(&engine, store.view(), *space, 0);
        for window in *windows {
            open(&mut engine, &mut store.view_mut(), id, *window);
        }
    }
    engine.serialize_to_string(store.view())
}

/// `saved` loaded, and the core seeded from its topology.
fn load(saved: &str) -> (LayoutEngine, OwnedWindows) {
    let StartingLayout { engine, topology } = LayoutEngine::deserialize_from_str(saved).unwrap();
    (engine, OwnedWindows::joining(&topology))
}

fn boot(settings: &VirtualWorkspaceSettings, saved: &str) -> (LayoutEngine, OwnedWindows) {
    let (mut engine, mut store) = load(saved);
    engine.await_topology(store.view().core.catalog());
    engine
        .finish_loading(&mut store.view_mut(), settings, &LayoutSettings::default())
        .unwrap();
    (engine, store)
}

fn resolve(
    engine: &mut LayoutEngine,
    store: &mut WindowsMut<'_>,
    current: &[(SpaceId, &str)],
    inventory: Inventory<'_>,
) {
    let size = CGSize::new(1200.0, 800.0);
    let current: Vec<_> = current.iter().map(|(s, d)| (*s, (*d).to_owned(), size)).collect();
    let inventory = inventory.iter().map(|(d, s)| ((*d).to_owned(), s.to_vec())).collect();
    engine.resolve_saved_spaces(store, &current, current.len(), &inventory);
}

fn observe(
    engine: &mut LayoutEngine,
    store: &mut WindowsMut<'_>,
    space: SpaceId,
    window: WindowId,
    live: &WindowFingerprint,
) -> bool {
    engine.is_restoring()
        && engine.reconcile_saved_window(
            store,
            window,
            live,
            MatchScope::Space(space),
            &mut Pool::Startup,
        )
}

fn restore(
    engine: &mut LayoutEngine,
    store: &mut WindowsMut<'_>,
    file: &str,
    scope: RestoreScope,
    active_space: SpaceId,
    source: RestoreSource,
) -> anyhow::Result<RestoreReport> {
    restore_on(engine, store, file, scope, active_space, source, &[active_space])
}

fn restore_on(
    engine: &mut LayoutEngine,
    store: &mut WindowsMut<'_>,
    file: &str,
    scope: RestoreScope,
    active_space: SpaceId,
    source: RestoreSource,
    visible: &[SpaceId],
) -> anyhow::Result<RestoreReport> {
    let path = std::env::temp_dir().join(format!(
        "rift-persistence-test-{}-{}.ron",
        std::process::id(),
        SAVE_TEMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed),
    ));
    fs::write(&path, file).unwrap();
    let request = RestoreRequest { scope, active_space, source };
    let result =
        engine.restore_layout(path.clone(), request, visible, store, &LayoutSettings::default());
    let _ = fs::remove_file(path);
    result
}

fn tree(engine: &LayoutEngine, id: VirtualWorkspaceId) -> Vec<WindowId> {
    let entry = &engine.workspaces[id];
    (entry.layout_state.active().into_iter())
        .flat_map(|layout| entry.layout_system.windows(layout, WindowQuery::All))
        .collect()
}

fn with_active_space(file: String, space: SpaceId) -> String {
    file.replace(
        r#""saved_active_space":None"#,
        &format!(r#""saved_active_space":Some({})"#, space.get()),
    )
}

/// A file carrying raw floating state, as older versions wrote it.
fn with_floating(
    file: String,
    marked: &[WindowId],
    frames: &[(VirtualWorkspaceId, WindowId, CGRect)],
) -> String {
    let floating = FloatingManager::marking(marked);
    let mut positions = FloatingPositionStore::default();
    frames
        .iter()
        .for_each(|(id, window, frame)| positions.store(*id, *window, *frame));
    file.replacen(
        r#""floating":(floating_windows:[],last_floating_focus:None),"floating_positions":(positions:{})"#,
        &format!(
            r#""floating":{},"floating_positions":{}"#,
            ron::ser::to_string(&floating).unwrap(),
            ron::ser::to_string(&positions).unwrap(),
        ),
        1,
    )
}

fn assert_rejected(file: &str, message: &str) {
    let error = LayoutEngine::deserialize_from_str(file).err().expect("file must be rejected");
    assert!(error.to_string().contains(message), "{error}");
}

#[test]
fn restores_legacy_slots_and_atomically_installs_workspace_contents() {
    let per_display = VirtualWorkspaceSettings::default();
    let shared = VirtualWorkspaceSettings {
        mode: WorkspaceMode::Global,
        default_workspace_count: 2,
        workspace_names: vec!["One".into(), "Two".into()],
        ..Default::default()
    };
    let [a, b, c] = [900, 901, 902].map(SpaceId::new);
    let (w1, w2, w3) = (win(7, 1), win(7, 2), win(7, 3));
    let other = win(8, 4);
    let settings = LayoutSettings::default();

    // Format: every layout system keeps its exact structure, in files of every age.
    for (mode, tag) in [
        (LayoutMode::Traditional, "traditional"),
        (LayoutMode::Bsp, "bsp"),
        (LayoutMode::Stack, "stack"),
        (LayoutMode::MasterStack, "master_stack"),
        (LayoutMode::Scrolling, "scrolling"),
    ] {
        let (mut engine, mut store) = fresh(&per_display, &[(a, "x")]);
        let id = ws(&engine, store.view(), a, 0);
        let _ = engine.switch_workspace_layout_mode(store.view(), a, id, mode);
        [w1, w2, w3]
            .iter()
            .for_each(|w| open(&mut engine, &mut store.view_mut(), id, *w));
        let saved = engine.serialize_to_string(store.view());
        let (loaded, loaded_store) = load(&saved);
        let ron_of = |engine: &LayoutEngine, windows: Windows<'_>| {
            let space = engine
                .workspaces
                .reading(windows)
                .workspace_space(id)
                .expect("a listed workspace has a Space");
            ron::ser::to_string(&engine.workspaces[id].saved(space)).unwrap()
        };
        assert_eq!(
            ron_of(&loaded, loaded_store.view()),
            ron_of(&engine, store.view())
        );

        let system = VirtualWorkspace::create_layout_system(mode, &settings);
        let current = ron::ser::to_string(&system).unwrap();
        let prefix = format!("{tag}((");
        let legacy = format!("(kind:\"{tag}\",{})", &current[prefix.len()..current.len() - 2]);
        let migrated = super::snapshot::migrate_legacy_layout_system_tags(&legacy).unwrap();
        let _: LayoutSystemKind = ron::from_str(&migrated).unwrap();
    }
    let empty = session(&per_display, &[(a, "x", &[])]);
    LayoutEngine::deserialize_from_str(&empty.replacen("\"schema_version\":5,", "", 1)).unwrap();
    assert_rejected(
        &empty.replacen("\"schema_version\":5", "\"schema_version\":6", 1),
        "newer than supported",
    );
    for version in [None, Some(1), Some(2)] {
        let header = version.map(|v| format!("\"schema_version\":{v},")).unwrap_or_default();
        let old = LEGACY_V2.replacen("\"schema_version\":2,", &header, 1);
        let (mut loaded, joined) = load(&old);
        let id = loaded
            .workspaces
            .reading(joined.view())
            .active_workspace(SpaceId::new(901))
            .unwrap();
        assert_eq!(loaded.workspaces[id].layout_mode, LayoutMode::Stack);
        // The other display size's layout is dropped as the file becomes live; only the active
        // layout's tree is left, its windows still the workspace's (they were in both).
        // The file's layouts for Main: (idx:1) at 1200x800, the active one, and (idx:2) at
        // 1600x1000.
        let layout = |idx: u64| -> crate::layout_engine::LayoutId {
            slotmap::KeyData::from_ffi((1 << 32) | idx).into()
        };
        assert_eq!(loaded.workspaces[id].layout_state.active(), Some(layout(1)));
        assert!(!loaded.workspaces[id].layout_system.contains_layout(layout(2)));
        assert_eq!(loaded.workspaces[id].last_focused(), Some(win(9, 2)));
        // The loaded windows are dormant until seen again (upstream #663).
        assert_eq!(tree(&loaded, id).len(), 2);
        if let Some(layout) = loaded.workspaces[id].layout_state.active() {
            assert!(
                loaded.workspaces[id]
                    .layout_system
                    .windows(layout, WindowQuery::Visible)
                    .is_empty()
            );
        }
        loaded.workspaces[id].ensure_layout_for_size(CGSize::new(1600.0, 1000.0));
        assert_eq!(loaded.workspaces[id].layout_state.active(), Some(layout(1)));
        let canonical = loaded.serialize_to_string(joined.view());
        assert!(!canonical.contains("\"workspace_layouts\":"));
        let (reloaded, _) = load(&canonical);
        assert_eq!(reloaded.persistence.get(&win(9, 3)).unwrap().workspace, id);
        assert_eq!(
            reloaded.persistence.get(&win(9, 3)).unwrap().frame,
            Some(CGRect::new(CGPoint::new(12.0, 34.0), CGSize::new(400.0, 300.0))),
        );
    }
    let (mut engine, mut store) = fresh(&shared, &[(a, "x"), (b, "y")]);
    let moved = engine.workspaces.reading(store.view()).active_workspace(a).unwrap();
    engine.workspaces.transfer_workspace(
        &mut store.view_mut(),
        moved,
        b,
        None,
        WorkspaceTransferReason::DisplayDeparture,
    );
    let replacement = engine.workspaces.reading(store.view()).active_workspace(a);
    let saved = engine.serialize_to_string(store.view());
    let current = &saved[activations_at(&saved)];
    let old = ron::ser::to_string(&HashMap::from_iter([
        (a, (None::<VirtualWorkspaceId>, moved)),
        (
            b,
            (
                None,
                engine.workspaces.reading(store.view()).active_workspace(b).unwrap(),
            ),
        ),
    ]))
    .unwrap();
    let file = saved.replacen(current, &old, 1);
    let (loaded, loaded_windows) = load(&file);
    assert_eq!(
        loaded.workspaces.reading(loaded_windows.view()).active_workspace(a),
        replacement
    );
    assert_eq!(
        loaded.workspaces.reading(loaded_windows.view()).active_workspace_per_space()[&a]
            .remembered(),
        Some(moved)
    );

    // Validation: a bad file fails whole and leaves the live engine exactly as it was.
    let good = session(&per_display, &[(a, "x", &[w1])]);
    let id = {
        let (loaded, loaded_windows) = load(&good);
        loaded.workspaces.reading(loaded_windows.view()).workspace_ids(a)[0]
    };
    let negative = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(-1.0, 1.0));
    assert_rejected(
        &good.replacen("width:800.0", "width:-1.0", 1),
        "invalid persisted size",
    );
    assert_rejected(
        &with_floating(good.clone(), &[], &[(id, w1, negative)]),
        "invalid floating frame",
    );
    assert_rejected(
        &LEGACY_V2.replacen("((901),", "((902),", 1),
        "invalid workspace layouts",
    );
    assert_rejected(
        &LEGACY_V2.replacen("(idx:3,version:1)", "(idx:999999,version:1)", 1),
        "invalid workspace layouts",
    );
    assert_rejected(
        &LEGACY_V2.replacen(
            "selected_child:(idx:3,version:1)",
            "selected_child:(idx:999999,version:1)",
            1,
        ),
        "layout selection references an invalid child",
    );
    let layout = good.find("layout:Some((idx:").unwrap();
    let version = layout + good[layout..].find("version:1").unwrap();
    let mut dangling = good.clone();
    dangling.replace_range(version..version + 9, "version:9999");
    assert_rejected(&dangling, "references missing layout");
    let (mut engine, mut store) = boot(&per_display, &good);
    resolve(&mut engine, &mut store.view_mut(), &[(a, "x")], &[("x", &[a])]);
    let before = engine.serialize_to_string(store.view());
    for bad in [
        good[..good.len() - 20].to_owned(),
        good.replacen("\"schema_version\":5", "\"schema_version\":99", 1),
        good.replacen("width:800.0", "width:-1.0", 1),
    ] {
        for scope in [RestoreScope::Space, RestoreScope::Workspace] {
            let source = RestoreSource::CurrentSpace;
            assert!(restore(&mut engine, &mut store.view_mut(), &bad, scope, a, source).is_err());
            assert_eq!(engine.serialize_to_string(store.view()), before);
        }
    }

    // Restore: matched windows take saved slots, current windows stay, the rest leave no trace.
    let portable = with_active_space(
        session(&per_display, &[(a, "x", &[w1, w2]), (b, "y", &[other])]),
        a,
    );
    let (mut engine, mut store) = fresh(&per_display, &[(c, "z")]);
    let target = ws(&engine, store.view(), c, 0);
    let name = engine.workspaces[target].name.clone();
    let absent = win(9, 1);
    let outsider = win(7, 2);
    open(&mut engine, &mut store.view_mut(), target, absent);
    open(&mut engine, &mut store.view_mut(), target, w1);
    let sibling = ws(&engine, store.view(), c, 1);
    open(&mut engine, &mut store.view_mut(), sibling, outsider);
    let report = restore(
        &mut engine,
        &mut store.view_mut(),
        &portable,
        RestoreScope::Workspace,
        c,
        RestoreSource::SavedActiveSpace,
    )
    .unwrap();
    assert_eq!(
        (report.matched, report.unmatched, report.workspaces_replaced),
        (1, 1, 1)
    );
    assert_eq!(tree(&engine, target), [w1, absent]);
    assert_eq!(
        tree(&engine, sibling),
        [outsider],
        "a sibling's live window is not consumed"
    );
    assert_eq!(
        engine.workspaces[target].name, name,
        "contents replace, identity stays"
    );
    assert_eq!(
        engine.workspaces.reading(store.view()).workspace_space(target),
        Some(c)
    );
    assert!(engine.persistence.len() == 0);
}

#[test]
fn single_display_restore_keeps_the_surviving_desktops_catalog() {
    let settings = VirtualWorkspaceSettings {
        mode: WorkspaceMode::Global,
        default_workspace_count: 2,
        workspace_names: vec!["1".into(), "2".into()],
        ..Default::default()
    };
    let (old, current) = (SpaceId::new(801), SpaceId::new(802));
    for exposed in [true, false] {
        let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
        let mut store = OwnedWindows::default();
        engine
            .workspaces
            .ensure_visible_spaces(&mut store.view_mut(), &[current], 1, |_| None);
        engine.workspaces.ensure_space_initialized(&mut store.view_mut(), old);
        if exposed {
            engine.update_space_display(store.view(), old, Some("display"));
        }
        engine.update_space_display(store.view(), current, Some("display"));
        let expected = engine.workspaces.reading(store.view()).workspace_ids(current);
        let saved = engine.serialize_to_string(store.view());
        let (mut engine, mut store) = boot(&settings, &saved);
        resolve(&mut engine, &mut store.view_mut(), &[(current, "display")], &[(
            "display",
            &[current],
        )]);
        assert_eq!(
            engine.workspaces.reading(store.view()).workspace_ids(current),
            expected
        );
    }
}

#[test]
fn global_single_display_restore_stays_in_the_windows_native_space() {
    let settings = VirtualWorkspaceSettings {
        mode: WorkspaceMode::Global,
        ..Default::default()
    };
    let (a, b) = (SpaceId::new(801), SpaceId::new(802));
    let window = win(80, 1);
    let file = session(&settings, &[(a, "display", &[window])]);
    for current in [a, b] {
        let (mut engine, mut store) = boot(&settings, &file);
        resolve(&mut engine, &mut store.view_mut(), &[(current, "display")], &[(
            "display",
            &[a, b],
        )]);
        engine
            .workspaces
            .ensure_visible_spaces(&mut store.view_mut(), &[current], 1, |_| None);
        let target = ws(&engine, store.view(), current, 0);
        open(&mut engine, &mut store.view_mut(), target, window);
        assert_eq!(
            observe(
                &mut engine,
                &mut store.view_mut(),
                current,
                window,
                &evidence(window)
            ),
            current == a
        );
        assert_eq!(store.view().workspace_for_window(window), Some(target));
    }
}

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self { Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1) }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize { (self.next() % n as u64) as usize }
}

type CoreActivation = rift_core::workspaces::Activation<VirtualWorkspaceId>;

/// An activation's shape: what it shows, and whether it has history and memory.
fn shape(activation: &CoreActivation) -> &'static str {
    use rift_core::workspaces::Activation::{Showing, Vacant};
    match activation {
        Showing {
            previous: None,
            remembered: None,
            ..
        } => "showing",
        Showing {
            previous: Some(_),
            remembered: None,
            ..
        } => "showing, previous",
        Showing {
            previous: None,
            remembered: Some(_),
            ..
        } => "showing, remembered",
        Showing {
            previous: Some(_),
            remembered: Some(_),
            ..
        } => "showing, previous, remembered",
        Vacant { remembered: None } => "vacant",
        Vacant { remembered: Some(_) } => "vacant, remembered",
    }
}

/// The core's topology: its catalog in order, and its activations by Space.
fn topology_of(
    core: &crate::roc_twin::TwinnedWorkspaces,
) -> (
    Vec<(VirtualWorkspaceId, SpaceId)>,
    Vec<(SpaceId, CoreActivation)>,
) {
    let mut activations = core.activations().to_vec();
    activations.sort_by_key(|&(space, _)| space);
    (core.catalog().to_vec(), activations)
}

/// A store driven by `seed` through the workspace store's topology writers: workspaces created,
/// shown from another Space, remembered (also on a Space never exposed), moved between Spaces,
/// and Spaces removed.
fn drawn(settings: &VirtualWorkspaceSettings, seed: u64) -> (LayoutEngine, OwnedWindows) {
    let mut rng = Rng::new(seed);
    let all = [
        (SpaceId::new(301), "d1"),
        (SpaceId::new(302), "d2"),
        (SpaceId::new(303), "d3"),
    ];
    let spaces = &all[..1 + rng.below(all.len())];
    let (mut engine, mut store) = fresh(settings, spaces);
    let unexposed = SpaceId::new(304);
    let space = |rng: &mut Rng| spaces[rng.below(spaces.len())].0;
    for _ in 0..rng.below(14) {
        let catalog: Vec<_> = engine.workspaces.reading(store.view()).catalog().collect();
        let Some(&workspace) = catalog.get(rng.below(catalog.len().max(1))) else {
            break;
        };
        let windows = &mut store.view_mut();
        match rng.below(6) {
            0 => {
                let on = space(&mut rng);
                let _ = engine.workspaces.create_workspace(windows, on, None);
            }
            1 => {
                let from = space(&mut rng);
                engine.workspaces.set_active_workspace_from(windows, from, workspace);
            }
            2 => {
                let on = space(&mut rng);
                engine.workspaces.remember_on(windows, on, workspace);
            }
            3 => engine.workspaces.remember_on(windows, unexposed, workspace),
            4 => {
                let gone = if rng.below(2) == 0 {
                    unexposed
                } else {
                    space(&mut rng)
                };
                engine
                    .workspaces
                    .remove_space(windows, gone, |_| rift_core::workspaces::Successor::Unassign);
            }
            _ => {
                let to = space(&mut rng);
                engine.workspaces.transfer_workspace(
                    windows,
                    workspace,
                    to,
                    None,
                    WorkspaceTransferReason::DisplayDeparture,
                );
            }
        }
    }
    (engine, store)
}

/// The saved form carries the topology whole: over drawn stores in both modes, the core a load
/// seeds holds exactly the saving core's catalog and activations, and the draws reach every
/// activation shape in each mode.
#[test]
fn a_saved_topology_seeds_the_core_it_was_saved_from() {
    let per_display = VirtualWorkspaceSettings::default();
    let shared = VirtualWorkspaceSettings {
        mode: WorkspaceMode::Global,
        default_workspace_count: 2,
        ..Default::default()
    };
    for (mode, settings) in [("per-display", &per_display), ("shared", &shared)] {
        let mut shapes = std::collections::BTreeSet::new();
        for seed in 0..300 {
            let (engine, store) = drawn(settings, seed);
            let saving = topology_of(&store.core);
            shapes.extend(saving.1.iter().map(|(_, activation)| shape(activation)));
            let saved = engine.serialize_to_string(store.view());
            let (_, joined) = load(&saved);
            assert_eq!(topology_of(&joined.core), saving, "{mode}, seed {seed}");
        }
        assert_eq!(shapes.len(), 6, "{mode}: the draws reach only {shapes:?}");
    }
}

/// The fixture states: one drawn store in each mode (four activations, four shapes), with a
/// window tiled on the first workspace.
fn fixture_state(mode: &str) -> (LayoutEngine, OwnedWindows) {
    let (settings, seed) = match mode {
        "per-display" => (VirtualWorkspaceSettings::default(), 14),
        _ => (
            VirtualWorkspaceSettings {
                mode: WorkspaceMode::Global,
                default_workspace_count: 2,
                ..Default::default()
            },
            28,
        ),
    };
    let (mut engine, mut store) = drawn(&settings, seed);
    let first = engine.workspaces.reading(store.view()).catalog().next().unwrap();
    open(&mut engine, &mut store.view_mut(), first, win(7, 1));
    (engine, store)
}

/// Where `file` holds its saved activations (the map, braces and all).
fn activations_at(file: &str) -> std::ops::Range<usize> {
    let key = "active_workspace_per_space:";
    let start = file.find(key).expect("a saved store has its activations") + key.len();
    let mut depth = 0;
    let end = start
        + file[start..]
            .char_indices()
            .find_map(|(at, c)| {
                depth += match c {
                    '{' | '(' | '[' => 1,
                    '}' | ')' | ']' => -1,
                    _ => 0,
                };
                (depth == 0).then_some(at + 1)
            })
            .unwrap();
    start..end
}

/// `file` with its saved activations in Space order: written from a hash map, their order is the
/// map's, so two writers agree on the activations as a map, not on their order.
fn activations_in_order(file: &str) -> String {
    let at = activations_at(file);
    let activations: BTreeMap<SpaceId, ron::Value> = ron::from_str(&file[at.clone()]).unwrap();
    format!(
        "{}{}{}",
        &file[..at.start],
        ron::ser::to_string(&activations).unwrap(),
        &file[at.end..]
    )
}

/// Saved files stay compatible both ways, through fixtures the serializer wrote before the core
/// took the saved topology at the load boundary: each loads into the core it was saved from, and
/// the same state is saved as the same file (its activations as a map), so a build from before
/// reads what this one writes.
#[test]
fn files_saved_before_the_topology_boundary_load_and_are_written_alike() {
    for (mode, file) in [
        (
            "per-display",
            include_str!("fixtures/saved-before-2a-per-display.ron"),
        ),
        ("shared", include_str!("fixtures/saved-before-2a-shared.ron")),
    ] {
        let (engine, store) = fixture_state(mode);
        let (_, joined) = load(file);
        assert_eq!(topology_of(&joined.core), topology_of(&store.core), "{mode}");
        let saved = engine.serialize_to_string(store.view());
        assert_eq!(
            activations_in_order(&saved),
            activations_in_order(file),
            "{mode}"
        );
    }
}

/// A saved topology that names what it can't hold is refused whole at the load boundary.
#[test]
fn a_saved_topology_naming_what_it_cannot_hold_is_refused() {
    let file = include_str!("fixtures/saved-before-2a-per-display.ron");
    let showing = "(301):(current:Some((idx:1,version:1)),previous:None,remembered:None)";
    let remembering = "(304):(current:None,previous:None,remembered:Some((idx:6,version:1)))";
    assert!(file.contains(showing) && file.contains(remembering));
    for (broken, refusal) in [
        (
            file.replacen(showing, &showing.replace("idx:1,", "idx:5,"), 1),
            "native space 301 has an invalid active workspace",
        ),
        (
            file.replacen(
                showing,
                &showing.replace("previous:None", "previous:Some((idx:60,version:1))"),
                1,
            ),
            "native space 301 has an invalid previous workspace",
        ),
        (
            file.replacen(remembering, &remembering.replace("idx:6,", "idx:60,"), 1),
            "native space 304 remembers a missing workspace",
        ),
        (
            file.replacen(&format!("{showing},"), "", 1)
                .replacen(&format!(",{showing}"), "", 1),
            "workspace VirtualWorkspaceId(1v1) for native space 301 is not indexed",
        ),
    ] {
        assert_rejected(&broken, &format!("invalid workspace topology: {refusal}"));
    }
}

/// A catalog keeps its removed slots across a save: over drawn stores in both modes (removals
/// among the draws), the store a load gives back allocates the next workspace's id as the saving
/// store does, and both then hold the same ids. The draws reach a reused slot (an id whose
/// version is above 1) in each mode. (The loaded engine is not booted: the boot appends
/// workspaces of its own, so the two would no longer allocate from the same table.)
#[test]
fn a_saved_catalog_allocates_after_a_removal_as_the_store_it_was_saved_from() {
    let per_display = VirtualWorkspaceSettings::default();
    let shared = VirtualWorkspaceSettings {
        mode: WorkspaceMode::Global,
        default_workspace_count: 2,
        ..Default::default()
    };
    for (mode, settings) in [("per-display", &per_display), ("shared", &shared)] {
        let mut reused = 0;
        for seed in 0..300 {
            let (mut engine, mut store) = drawn(settings, seed);
            let (mut loaded, mut joined) = load(&engine.serialize_to_string(store.view()));
            let Some(on) = store.view().core.catalog().first().map(|&(_, on)| on) else {
                continue;
            };
            let next = engine.workspaces.create_workspace(&mut store.view_mut(), on, None);
            let after_load = loaded.workspaces.create_workspace(&mut joined.view_mut(), on, None);
            assert_eq!(
                after_load.ok(),
                next.as_ref().ok().copied(),
                "{mode}, seed {seed}"
            );
            if next.is_ok_and(|id| slotmap::Key::data(&id).as_ffi() >> 32 > 1) {
                reused += 1;
            }
            assert_eq!(
                loaded.workspaces.workspaces.keys().collect::<Vec<_>>(),
                engine.workspaces.workspaces.keys().collect::<Vec<_>>(),
                "{mode}, seed {seed}"
            );
        }
        assert!(reused > 0, "{mode}: no draw reuses a removed slot");
    }
}

/// A restore reads the file's topology as data and writes the live core through the store's
/// writers: each restored Space shows the workspace the file showed (not merely its first), and a
/// window the restore places on another display's Space is reported as moved there.
#[test]
fn a_restore_shows_what_the_file_showed_and_reports_windows_it_moves_between_spaces() {
    let per_display = VirtualWorkspaceSettings::default();
    let [a, b, c, d] = [910, 911, 912, 913].map(SpaceId::new);
    let (w1, w2) = (win(7, 1), win(7, 2));

    // Saved: Space a shows its second workspace, holding w1.
    let (mut engine, mut store) = fresh(&per_display, &[(a, "x")]);
    let second = ws(&engine, store.view(), a, 1);
    open(&mut engine, &mut store.view_mut(), second, w1);
    assert_eq!(
        engine.workspaces.set_active_workspace(&mut store.view_mut(), a, second),
        rift_core::workspaces::Activate::Show
    );
    let file = with_active_space(engine.serialize_to_string(store.view()), a);

    let (mut engine, mut store) = fresh(&per_display, &[(c, "z")]);
    assert_eq!(
        engine.workspaces.reading(store.view()).active_workspace(c),
        Some(ws(&engine, store.view(), c, 0))
    );
    restore(
        &mut engine,
        &mut store.view_mut(),
        &file,
        RestoreScope::Space,
        c,
        RestoreSource::SavedActiveSpace,
    )
    .unwrap();
    assert_eq!(
        engine.workspaces.reading(store.view()).active_workspace(c),
        Some(ws(&engine, store.view(), c, 1)),
        "the restored Space shows the workspace the file showed"
    );

    // Saved: w2 on display y's Space b. Live: w2 on display x's Space c, display y on Space d.
    let file = session(&per_display, &[(a, "x", &[]), (b, "y", &[w2])]);
    let (mut engine, mut store) = fresh(&per_display, &[(c, "x"), (d, "y")]);
    let on_c = ws(&engine, store.view(), c, 0);
    open(&mut engine, &mut store.view_mut(), on_c, w2);
    let report = restore_on(
        &mut engine,
        &mut store.view_mut(),
        &file,
        RestoreScope::Displays,
        c,
        RestoreSource::CurrentSpace,
        &[c, d],
    )
    .unwrap();
    assert_eq!(report.moved, vec![(w2, c, d)]);
    assert_eq!(
        engine
            .workspaces
            .reading(store.view())
            .workspace_space(store.view().workspace_for_window(w2).unwrap()),
        Some(d)
    );
}

// Upstream's tests for ghost tiles after a restore (#663, f08825a4), carried over. A window is
// minimized through the store's setter here, which keeps the lifecycle's facts in step (upstream
// writes the AX state directly).

#[test]
fn checkpoint_keeps_unavailable_tile_dormant_until_readmission() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(900);
    let (ardia, mail) = (win(7, 1), win(8, 2));
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Traditional);
    open(&mut engine, &mut store.view_mut(), workspace, ardia);
    open(&mut engine, &mut store.view_mut(), workspace, mail);
    let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1920.0, 1080.0));
    let frames = |engine: &mut LayoutEngine, store: &OwnedWindows| {
        engine.calculate_layout(
            store.view(),
            space,
            screen,
            &Default::default(),
            Default::default(),
        )
    };
    let split = frames(&mut engine, &store);
    assert_eq!(split.len(), 2);
    assert!(split.iter().all(|(_, frame)| frame.size.width == 960.0));
    let checkpoint = engine.serialize_to_string(store.view());

    store.view_mut().set_minimized(mail, true);
    let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowSuspended(mail));
    assert_eq!(frames(&mut engine, &store), [(ardia, screen)]);
    for _ in 0..2 {
        let report = restore(
            &mut engine,
            &mut store.view_mut(),
            &checkpoint,
            RestoreScope::Space,
            space,
            RestoreSource::CurrentSpace,
        )
        .unwrap();
        assert_eq!(report.matched, 2);
        assert_eq!(frames(&mut engine, &store), [(ardia, screen)]);
        assert_eq!(tree(&engine, workspace), [ardia, mail]);
        assert!(!engine.workspaces[workspace].layout_system.window_participates(mail));
    }

    store.view_mut().set_minimized(mail, false);
    let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, mail));
    assert_eq!(frames(&mut engine, &store), split);
}

#[test]
fn startup_slots_stay_dormant_until_matched_and_admitted() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(900);
    let (first, saved, restarted) = (win(7, 1), win(8, 2), win(9, 3));
    for mode in [
        LayoutMode::Traditional,
        LayoutMode::Bsp,
        LayoutMode::Stack,
        LayoutMode::MasterStack,
        LayoutMode::Scrolling,
        LayoutMode::Floating,
    ] {
        let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
        let workspace = ws(&engine, store.view(), space, 0);
        engine.switch_workspace_layout_mode(store.view(), space, workspace, mode);
        open(&mut engine, &mut store.view_mut(), workspace, first);
        open(&mut engine, &mut store.view_mut(), workspace, saved);
        let expected = tree(&engine, workspace)
            .into_iter()
            .map(|window| if window == saved { restarted } else { window })
            .collect::<Vec<_>>();
        let checkpoint = engine.serialize_to_string(store.view());
        let (mut engine, mut store) = boot(&settings, &checkpoint);
        let displays = [(space, "display")];
        resolve(&mut engine, &mut store.view_mut(), &displays, &[("display", &[
            space,
        ])]);
        let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1200.0, 800.0));
        let frames = |engine: &mut LayoutEngine, store: &OwnedWindows| {
            engine.calculate_layout(
                store.view(),
                space,
                screen,
                &Default::default(),
                Default::default(),
            )
        };
        assert!(frames(&mut engine, &store).is_empty(), "{mode:?}");

        let mut live = live_state(saved);
        live.info.sys_id = live_state(restarted).info.sys_id;
        live.info.is_minimized = true;
        let fingerprint = WindowFingerprint::of(restarted, &live);
        store.view_mut().insert_manageable_window(restarted, live);
        assert!(observe(
            &mut engine,
            &mut store.view_mut(),
            space,
            restarted,
            &fingerprint
        ));
        let _ =
            engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, restarted));
        assert_eq!(tree(&engine, workspace), expected, "{mode:?}");
        assert!(frames(&mut engine, &store).is_empty(), "{mode:?}");
        assert!(
            !engine.workspaces[workspace].layout_system.window_participates(restarted),
            "{mode:?}"
        );

        assert_eq!(
            engine.discard_unmatched_candidates_for_app(store.view(), first.pid, None, &[space]),
            1
        );
        assert_eq!(tree(&engine, workspace), [restarted], "{mode:?}");

        store.view_mut().set_minimized(restarted, false);
        let _ =
            engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, restarted));
        assert!(
            engine.workspaces[workspace].layout_system.window_participates(restarted),
            "{mode:?}"
        );
        assert_eq!(frames(&mut engine, &store)[0].0, restarted, "{mode:?}");
    }
}

#[test]
fn scrolling_checkpoint_preserves_selection_and_viewport_through_readmission() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(900);
    let windows = [win(7, 1), win(8, 2), win(9, 3)];
    let selected = windows[2];
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Scrolling);
    for window in windows {
        open(&mut engine, &mut store.view_mut(), workspace, window);
    }
    let layout = engine.workspaces[workspace].active_layout().unwrap();
    let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1200.0, 800.0));
    let frames = |engine: &mut LayoutEngine, store: &OwnedWindows| {
        engine.calculate_layout(
            store.view(),
            space,
            screen,
            &Default::default(),
            Default::default(),
        )
    };
    let _ = frames(&mut engine, &store);
    engine.workspaces[workspace]
        .layout_system
        .focus(layout, Focus::Select(selected))
        .handled;
    let expected = frames(&mut engine, &store);
    assert_ne!(expected[0].1.origin.x, screen.origin.x);
    let checkpoint = engine.serialize_to_string(store.view());

    for minimize_selection in [false, true] {
        store.view_mut().set_minimized(selected, minimize_selection);
        restore(
            &mut engine,
            &mut store.view_mut(),
            &checkpoint,
            RestoreScope::Space,
            space,
            RestoreSource::CurrentSpace,
        )
        .unwrap();
        assert_eq!(tree(&engine, workspace), windows);
        if minimize_selection {
            let visible = frames(&mut engine, &store);
            assert_eq!(
                visible.iter().map(|&(window, _)| window).collect::<Vec<_>>(),
                windows[..2]
            );
            assert!(visible.iter().any(|(_, frame)| frame.origin.x >= screen.origin.x
                && frame.origin.x < screen.max().x - 1.0));
            store.view_mut().set_minimized(selected, false);
            let _ = engine
                .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, selected));
        }
        assert_eq!(
            engine.workspaces[workspace].layout_system.selected_window(layout),
            Some(selected)
        );
        assert_eq!(frames(&mut engine, &store), expected);
    }
}

/// A display shown before its saved Space is resolved keeps that Space as its last: it is the
/// evidence the resolution remaps the saved Space by.
#[test]
fn a_display_holds_its_unresolved_saved_space_until_it_is_resolved() {
    let settings = VirtualWorkspaceSettings {
        mode: WorkspaceMode::PerDisplay,
        ..Default::default()
    };
    let (old, new) = (SpaceId::new(811), SpaceId::new(812));
    let file = session(&settings, &[(old, "display", &[win(81, 1)])]);
    let (mut engine, mut store) = boot(&settings, &file);
    let saved = engine.workspaces.reading(store.view()).workspace_ids(old);
    engine.update_space_display(store.view(), new, Some("display"));
    assert_eq!(engine.last_space_for_display_uuid("display"), Some(old));
    assert_eq!(engine.display_uuid_for_space(new), Some("display"));
    resolve(&mut engine, &mut store.view_mut(), &[(new, "display")], &[(
        "display",
        &[new],
    )]);
    assert_eq!(engine.workspaces.reading(store.view()).workspace_ids(new), saved);
    // Resolved, the display's last Space follows what it shows.
    engine.update_space_display(store.view(), new, Some("display"));
    assert_eq!(engine.last_space_for_display_uuid("display"), Some(new));
}

/// A saved Space that is gone, from a display still connected, is dropped with its display.
#[test]
fn a_gone_saved_space_leaves_no_display_behind() {
    let settings = VirtualWorkspaceSettings {
        mode: WorkspaceMode::PerDisplay,
        ..Default::default()
    };
    let (gone, last, new) = (SpaceId::new(821), SpaceId::new(822), SpaceId::new(823));
    let (engine, store) = fresh(&settings, &[(gone, "display"), (last, "display")]);
    let file = engine.serialize_to_string(store.view());
    let (mut engine, mut store) = boot(&settings, &file);
    resolve(&mut engine, &mut store.view_mut(), &[(new, "display")], &[(
        "display",
        &[new],
    )]);
    assert_eq!(
        engine.display_uuid_for_space(new),
        Some("display"),
        "the last one remapped"
    );
    assert_eq!(engine.display_uuid_for_space(gone), None);
    assert_eq!(engine.display_uuid_for_space(last), None);
}

/// A window an older multi-size file kept only in another display size's layout (an obsolete
/// one) stays its workspace's member after load, with no saved position: the obsolete layout is
/// dropped as the file becomes live, its windows counted as members first.
#[test]
fn a_window_saved_only_in_an_obsolete_layout_stays_its_workspaces_member() {
    use crate::layout_engine::LayoutSystem as _;
    use crate::layout_engine::systems::WindowChange;
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(951);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let id = ws(&engine, store.view(), space, 0);
    let (tiled, elsewhere) = (win(95, 1), win(95, 2));
    open(&mut engine, &mut store.view_mut(), id, tiled);
    // `elsewhere` is the workspace's, laid out only in another layout of its system.
    store.view_mut().insert_manageable_window(elsewhere, live_state(elsewhere));
    assert!(engine.workspaces.assign_window_to_workspace(
        &mut store.view_mut(),
        space,
        elsewhere,
        id
    ));
    let other = engine.workspaces[id].layout_system.create_layout();
    engine.workspaces[id]
        .layout_system
        .update(WindowChange::Add(other, elsewhere, None));
    let active = engine.workspaces[id].layout_state.active().unwrap();
    // As an older file wrote it: the other layout named obsolete beside the active one.
    let file = engine.serialize_to_string(store.view());
    let laid = format!("layout:Some({}),active_size:", ron::to_string(&active).unwrap());
    let at = file.find(&laid).expect("the workspace's layout state");
    // Just past the size's closing parenthesis, inside the layout state.
    let size = at + file[at..].find("active_size:(").unwrap();
    let end = size + file[size..].find(')').unwrap() + 1;
    let file = format!(
        "{},obsolete:[{}]{}",
        &file[..end],
        ron::to_string(&other).unwrap(),
        &file[end..]
    );
    let (loaded, _) = load(&file);
    let saved = &loaded.persistence.get(&elsewhere).unwrap();
    assert_eq!((saved.workspace, saved.frame), (id, None));
    assert!(!loaded.workspaces[id].layout_system.contains_layout(other));
    assert!(!tree(&loaded, id).contains(&elsewhere));
    assert!(tree(&loaded, id).contains(&tiled));
}

/// Switched into the floating mode, the windows the old layout did not show (floating ones here)
/// rejoin after its own, in id order, whatever order the workspace holds them in.
#[test]
fn windows_outside_the_old_layout_rejoin_a_new_mode_in_id_order() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(905);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Traditional);
    let tiled = win(9, 1);
    open(&mut engine, &mut store.view_mut(), workspace, tiled);
    // Floating windows join the workspace, not its layout; the later id first.
    for window in [win(8, 3), win(7, 2), win(8, 1)] {
        store.view_mut().insert_manageable_window(window, live_state(window));
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            window,
            workspace
        ));
        engine.floats.add_floating(window);
    }
    assert!(engine.switch_workspace_layout_mode(
        store.view(),
        space,
        workspace,
        LayoutMode::Floating
    ));
    let entry = &engine.workspaces[workspace];
    let layout = entry.active_layout().expect("the new mode's layout");
    assert_eq!(entry.layout_system.windows(layout, WindowQuery::All), vec![
        tiled,
        win(7, 2),
        win(8, 1),
        win(8, 3)
    ]);
}

/// A window toggled floating from a command whose Space is another display's (macOS's active
/// display moved, say to the desktop there, while the window kept rift's focus) leaves its own
/// workspace's tree: it is never floating and tiled at once.
#[test]
fn a_window_floated_from_another_displays_command_leaves_its_own_tree() {
    use crate::layout_engine::LayoutCommand;
    let settings = VirtualWorkspaceSettings::default();
    let (here, there) = (SpaceId::new(906), SpaceId::new(907));
    let (mut engine, mut store) = fresh(&settings, &[(here, "left"), (there, "right")]);
    let workspace = ws(&engine, store.view(), here, 0);
    engine.switch_workspace_layout_mode(store.view(), here, workspace, LayoutMode::Bsp);
    let (window, other) = (win(9, 1), win(9, 2));
    open(&mut engine, &mut store.view_mut(), workspace, window);
    open(&mut engine, &mut store.view_mut(), workspace, other);
    let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowFocused(here, window));
    assert_eq!(engine.focused_window(), Some(window));
    let frames = HashMap::default();
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(there),
        &[here, there],
        &frames,
        LayoutCommand::ToggleWindowFloating,
    );
    assert!(engine.floats.is_floating(window));
    let entry = &engine.workspaces[workspace];
    let layout = entry.active_layout().expect("its layout");
    assert_eq!(entry.layout_system.windows(layout, WindowQuery::All), vec![
        other
    ]);
}

/// A strip command acts on a scrolling workspace's layout through the engine's command door, and
/// on any other mode's layout does nothing.
#[test]
fn a_strip_command_acts_only_on_a_scrolling_layout() {
    use crate::layout_engine::LayoutCommand;
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(908);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    let frames = HashMap::default();
    let width_switch = |engine: &mut LayoutEngine, store: &mut OwnedWindows| {
        engine
            .handle_command(
                &mut store.view_mut(),
                Some(space),
                &[space],
                &frames,
                LayoutCommand::SwitchPresetColumnWidth { backwards: false },
            )
            .changed
    };
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Bsp);
    open(&mut engine, &mut store.view_mut(), workspace, win(9, 1));
    assert!(!width_switch(&mut engine, &mut store));
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Scrolling);
    let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1200.0, 800.0));
    let _ = engine.calculate_layout(
        store.view(),
        space,
        screen,
        &Default::default(),
        Default::default(),
    );
    assert!(width_switch(&mut engine, &mut store));
}

/// A floating window leaving its tree (the preserve-floating removal) keeps its floating mark; a
/// full removal takes it.
#[test]
fn a_preserve_floating_removal_keeps_the_floating_mark() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(909);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    let window = win(9, 1);
    open(&mut engine, &mut store.view_mut(), workspace, window);
    engine.floats.add_floating(window);
    let _ = engine.handle_event(
        &mut store.view_mut(),
        LayoutEvent::WindowRemovedPreserveFloating(window),
    );
    assert!(engine.floats.is_floating(window));
    let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(window));
    assert!(!engine.floats.is_floating(window));
}

/// An app's quit clears each workspace's last focus that was one of its windows, and leaves
/// another app's alone.
#[test]
fn a_quit_clears_only_its_own_apps_last_focus() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(910);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let (first, second) = (
        ws(&engine, store.view(), space, 0),
        ws(&engine, store.view(), space, 1),
    );
    let (quitting, staying) = (win(7, 1), win(8, 1));
    open(&mut engine, &mut store.view_mut(), first, quitting);
    open(&mut engine, &mut store.view_mut(), second, staying);
    engine.workspaces[first].set_last_focused(Some(quitting));
    engine.workspaces[second].set_last_focused(Some(staying));
    let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::AppClosed(7));
    assert_eq!(engine.workspaces[first].last_focused(), None);
    assert_eq!(engine.workspaces[second].last_focused(), Some(staying));
}

/// The floating toggle clears the focused window's floating display geometry: a later projection
/// starts from the frame it is given, not the retained one.
#[test]
fn the_floating_toggle_clears_the_focused_windows_display_geometry() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(911);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    let window = win(9, 1);
    open(&mut engine, &mut store.view_mut(), workspace, window);
    let here = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1200.0, 800.0));
    let there = CGRect::new(CGPoint::new(1200.0, 0.0), CGSize::new(1200.0, 800.0));
    let intended = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(400.0, 300.0));
    let given = CGRect::new(CGPoint::new(100.0, 100.0), CGSize::new(400.0, 300.0));
    let projected = store.view_mut().project_floating_frame(window, intended, Some(here), there);
    assert_ne!(projected, intended, "the projection is retained");
    engine.floats.set_focused(Some(window));
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(space),
        &[space],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ToggleWindowFloating,
    );
    assert_eq!(
        store.view_mut().project_floating_frame(window, given, Some(here), here),
        given
    );
}

/// A strip scroll that stays within the strip ends the run toward the workspace switch.
#[test]
fn a_strip_scroll_within_the_strip_resets_the_run() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(912);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let workspace = ws(&engine, store.view(), space, 0);
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Scrolling);
    open(&mut engine, &mut store.view_mut(), workspace, win(9, 1));
    let layout = engine.workspaces[workspace].active_layout().unwrap();
    engine.scroll_boundary =
        Some(((workspace, layout, crate::layout_engine::Direction::Right), 0.1));
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(space),
        &[space],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ScrollStrip {
            delta: rift_protocol::Amount::literal(0.1),
        },
    );
    assert_eq!(engine.scroll_boundary, None);
}

/// Unfloating rejoins the window's own workspace's tree, whichever display the command came from:
/// macOS's active display can move (a click on another display's desktop) while the window keeps
/// rift's focus. (Upstream added it to the command display's active workspace's tree instead,
/// a workspace the window is not assigned to.)
#[test]
fn unfloating_rejoins_the_windows_own_tree_from_another_displays_command() {
    let settings = VirtualWorkspaceSettings::default();
    let (left, right) = (SpaceId::new(913), SpaceId::new(914));
    let (mut engine, mut store) = fresh(&settings, &[(left, "left"), (right, "right")]);
    let (home, other) = (
        ws(&engine, store.view(), left, 0),
        ws(&engine, store.view(), right, 0),
    );
    let window = win(9, 1);
    open(&mut engine, &mut store.view_mut(), home, window);
    let toggle = |engine: &mut LayoutEngine, store: &mut OwnedWindows, space| {
        let _ = engine.handle_command(
            &mut store.view_mut(),
            Some(space),
            &[left, right],
            &HashMap::default(),
            rift_protocol::LayoutCommand::ToggleWindowFloating,
        );
    };
    engine.floats.set_focused(Some(window));
    toggle(&mut engine, &mut store, left);
    assert!(engine.floats.is_floating(window), "floated");
    toggle(&mut engine, &mut store, right);
    assert!(!engine.floats.is_floating(window), "unfloated");
    assert_eq!(
        tree(&engine, home),
        vec![window],
        "back in its own workspace's tree"
    );
    assert_eq!(
        tree(&engine, other),
        Vec::<WindowId>::new(),
        "not in the other display's"
    );
}

/// An unfloat with no tree to rejoin is refused: the window stays floating (upstream unmarked it,
/// leaving it in neither the floating set nor any tree).
#[test]
fn an_unfloat_with_no_tree_to_rejoin_leaves_the_window_floating() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(915);
    let (mut engine, mut store) = fresh(&settings, &[(space, "display")]);
    let window = win(9, 1);
    store.view_mut().insert_manageable_window(window, live_state(window));
    engine.floats.add_floating(window);
    engine.floats.set_focused(Some(window));
    let _ = engine.handle_command(
        &mut store.view_mut(),
        None,
        &[space],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ToggleWindowFloating,
    );
    assert!(
        engine.floats.is_floating(window),
        "no workspace: it stays floating"
    );
}

/// Entering floating fullscreen saves the frame under the window's own workspace, whichever
/// display the command came from.
#[test]
fn entering_fullscreen_from_another_displays_command_saves_the_frame_at_home() {
    let settings = VirtualWorkspaceSettings::default();
    let (left, right) = (SpaceId::new(916), SpaceId::new(917));
    let (mut engine, mut store) = fresh(&settings, &[(left, "left"), (right, "right")]);
    let (home, other) = (
        ws(&engine, store.view(), left, 0),
        ws(&engine, store.view(), right, 0),
    );
    let window = win(9, 1);
    open(&mut engine, &mut store.view_mut(), home, window);
    engine.floats.set_focused(Some(window));
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(left),
        &[left, right],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ToggleWindowFloating,
    );
    assert!(engine.floats.is_floating(window), "floated");
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(right),
        &[left, right],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ToggleFullscreen,
    );
    assert!(engine.floats.fullscreen_kind(window).is_some(), "entered");
    assert_eq!(
        engine.floats.get(other, window),
        None,
        "not under the other display's workspace"
    );
    assert!(engine.floats.get(home, window).is_some(), "saved at home");
}

/// The floating toggle's floating-mode refusal reads the window's own workspace, not the command
/// display's.
#[test]
fn the_floating_toggle_reads_the_windows_own_workspace_mode() {
    let settings = VirtualWorkspaceSettings::default();
    let (left, right) = (SpaceId::new(918), SpaceId::new(919));
    let (mut engine, mut store) = fresh(&settings, &[(left, "left"), (right, "right")]);
    let (home, other) = (
        ws(&engine, store.view(), left, 0),
        ws(&engine, store.view(), right, 0),
    );
    engine.switch_workspace_layout_mode(store.view(), right, other, LayoutMode::Floating);
    let window = win(9, 1);
    open(&mut engine, &mut store.view_mut(), home, window);
    engine.floats.set_focused(Some(window));
    let _ = engine.handle_command(
        &mut store.view_mut(),
        Some(right),
        &[left, right],
        &HashMap::default(),
        rift_protocol::LayoutCommand::ToggleWindowFloating,
    );
    assert!(
        engine.floats.is_floating(window),
        "its own workspace tiles: it floats"
    );
}

/// A display hidden from its Space resyncs that Space's scrolling widths: the per-display widths
/// it had give way to the defaults.
#[test]
fn a_hidden_display_resyncs_its_spaces_widths() {
    let settings = VirtualWorkspaceSettings::default();
    let mut layout_settings = LayoutSettings::default();
    layout_settings.scrolling.per_display.insert(
        "display".into(),
        crate::common::config::ScrollingWidthOverride {
            column_width_ratio: Some(0.4),
            ..Default::default()
        },
    );
    let default_ratio = layout_settings.scrolling.column_width_ratio;
    assert_ne!(default_ratio, 0.4);
    let space = SpaceId::new(920);
    let mut engine = LayoutEngine::new(&settings, &layout_settings);
    let mut store = OwnedWindows::default();
    engine
        .workspaces
        .ensure_visible_spaces(&mut store.view_mut(), &[space], 1, |_| None);
    let _ = engine.handle_event(
        &mut store.view_mut(),
        LayoutEvent::SpaceExposed(space, CGSize::new(1200.0, 800.0)),
    );
    let workspace = ws(&engine, store.view(), space, 0);
    engine.switch_workspace_layout_mode(store.view(), space, workspace, LayoutMode::Scrolling);
    let ratio = |engine: &LayoutEngine| match &engine.workspaces[workspace].layout_system {
        LayoutSystemKind::Scrolling(system) => system.configured_widths().0,
        _ => panic!("a scrolling workspace"),
    };
    engine.update_space_display(store.view(), space, Some("display"));
    assert_eq!(ratio(&engine), 0.4, "the display's widths");
    engine.update_space_display(store.view(), space, None);
    assert_eq!(ratio(&engine), default_ratio, "hidden: the defaults");
}

/// Saved by the engine before restoration's matching state became the core's machine (two
/// Spaces; a tiled pair, one of them floating with a frame, and a lone tiled window), and the
/// same engine's save of it once loaded.
const BEFORE_MATCHING_MACHINE: &str = include_str!("fixtures/before_matching_machine.ron");
const BEFORE_MATCHING_MACHINE_RESAVED: &str =
    include_str!("fixtures/before_matching_machine.resaved.ron");

#[test]
fn a_file_saved_before_the_matching_machine_loads_and_saves_as_it_did() {
    use rift_core::persistence::Restore;
    let (a, b) = (SpaceId::new(901), SpaceId::new(902));
    let (mut engine, store) = load(BEFORE_MATCHING_MACHINE);
    let (on_a, on_b) = (ws(&engine, store.view(), a, 0), ws(&engine, store.view(), b, 0));
    let frame = CGRect::new(CGPoint::new(12.0, 34.0), CGSize::new(400.0, 300.0));
    let expected = [
        (win(9, 1), on_a, None),
        (win(9, 2), on_a, Some(frame)),
        (win(7, 4), on_b, None),
    ];
    assert_eq!(engine.persistence.len(), expected.len());
    for (window, workspace, frame) in expected {
        let saved = engine.persistence.get(&window).unwrap();
        assert_eq!(
            format!("{:?}", saved.fingerprint),
            format!("{:?}", evidence(window))
        );
        assert_eq!((saved.workspace, saved.frame), (workspace, frame), "{window:?}");
    }
    assert!(engine.is_restoring());
    assert_eq!(
        engine.serialize_to_string(store.view()),
        BEFORE_MATCHING_MACHINE_RESAVED
    );

    engine.await_topology(store.view().core.catalog());
    assert_eq!(
        engine.persistence.machine().restore(),
        &Restore::AwaitingTopology {
            awaiting: expected.iter().map(|(window, ..)| *window).collect(),
            discoveries: Vec::new(),
        }
    );
    assert!(engine.saved_space_is_unresolved(Some(a)) && engine.saved_space_is_unresolved(Some(b)));
    assert!(!engine.is_restoring());
}

/// Faithful to the engine before the machine: an explicit restore during a startup's wait for the
/// topology does not wait. It matches at once against the windows in the workspaces it replaces
/// and leaves none of its own saved windows awaiting; startup candidates in those workspaces go
/// with their trees, and the startup's other candidates keep waiting.
#[test]
fn an_explicit_restore_during_the_startup_wait_matches_at_once_and_leaves_nothing_waiting() {
    let settings = VirtualWorkspaceSettings::default();
    let (a, b) = (SpaceId::new(901), SpaceId::new(902));
    let (replaced, elsewhere, explicit, absent) = (win(9, 1), win(7, 4), win(8, 5), win(8, 6));
    let checkpoint = session(&settings, &[
        (a, "display-a", &[replaced]),
        (b, "display-b", &[elsewhere]),
    ]);
    let (mut engine, mut store) = boot(&settings, &checkpoint);
    assert!(engine.persistence.machine().waits_for_topology());
    let target = ws(&engine, store.view(), a, 0);
    open(&mut engine, &mut store.view_mut(), target, explicit);

    let file = session(&settings, &[(a, "display-a", &[explicit, absent])]);
    let source = RestoreSource::CurrentSpace;
    let report = restore(
        &mut engine,
        &mut store.view_mut(),
        &file,
        RestoreScope::Space,
        a,
        source,
    )
    .unwrap();
    assert_eq!((report.matched, report.unmatched), (1, 1));
    for gone in [replaced, explicit, absent] {
        assert!(engine.persistence.get(&gone).is_none(), "{gone:?}");
    }
    assert_eq!(
        engine.persistence.machine().restore(),
        &rift_core::persistence::Restore::AwaitingTopology {
            awaiting: [elsewhere].into(),
            discoveries: Vec::new(),
        }
    );
}

/// An explicit restore's live window is matched against the startup's candidates too: exact
/// evidence proves a startup candidate elsewhere stale, and it goes.
#[test]
fn an_explicit_restore_proves_a_startup_candidate_elsewhere_stale() {
    let settings = VirtualWorkspaceSettings::default();
    let (a, b) = (SpaceId::new(901), SpaceId::new(902));
    let (elsewhere, restarted, saved) = (win(7, 4), win(7, 9), win(8, 5));
    let checkpoint = session(&settings, &[
        (a, "display-a", &[]),
        (b, "display-b", &[elsewhere]),
    ]);
    let (mut engine, mut store) = boot(&settings, &checkpoint);
    let target = ws(&engine, store.view(), a, 0);
    // The startup candidate's own window, under a new process-local id, now in the target.
    store.view_mut().insert_manageable_window(restarted, live_state(elsewhere));
    assert!(engine.workspaces.assign_window_to_workspace(
        &mut store.view_mut(),
        a,
        restarted,
        target
    ));
    engine.add_window_to_layout(store.view(), a, restarted);

    let file = session(&settings, &[(a, "display-a", &[saved])]);
    let source = RestoreSource::CurrentSpace;
    restore(
        &mut engine,
        &mut store.view_mut(),
        &file,
        RestoreScope::Space,
        a,
        source,
    )
    .unwrap();
    assert!(engine.persistence.get(&elsewhere).is_none());
    assert_eq!(
        engine.persistence.machine().restore(),
        &rift_core::persistence::Restore::Idle
    );
}

/// A saved window of an explicit restore under a startup candidate's key replaces it: the startup
/// candidate goes, and nothing under that key keeps waiting.
#[test]
fn an_explicit_restores_window_under_a_startup_candidates_key_replaces_it() {
    let settings = VirtualWorkspaceSettings::default();
    let (a, b) = (SpaceId::new(901), SpaceId::new(902));
    let shared = win(7, 4);
    let checkpoint = session(&settings, &[(a, "display-a", &[]), (b, "display-b", &[shared])]);
    let (mut engine, mut store) = boot(&settings, &checkpoint);
    let file = session(&settings, &[(a, "display-a", &[shared])]);
    let source = RestoreSource::CurrentSpace;
    restore(
        &mut engine,
        &mut store.view_mut(),
        &file,
        RestoreScope::Space,
        a,
        source,
    )
    .unwrap();
    assert!(engine.persistence.get(&shared).is_none());
    assert_eq!(
        engine.persistence.machine().restore(),
        &rift_core::persistence::Restore::Idle
    );
}

/// A discovery that finishes while the startup restore waits for the topology is kept, and
/// replayed once the topology is proven: the app's unmatched candidates go then, not before.
#[test]
fn a_discovery_during_the_wait_is_replayed_when_the_topology_is_proven() {
    let settings = VirtualWorkspaceSettings::default();
    let space = SpaceId::new(900);
    let saved = win(9, 1);
    let checkpoint = session(&settings, &[(space, "display", &[saved])]);
    let (mut engine, mut store) = boot(&settings, &checkpoint);
    assert_eq!(
        engine.discard_unmatched_candidates_for_app(store.view(), saved.pid, None, &[space]),
        0
    );
    assert!(engine.persistence.get(&saved).is_some(), "kept while waiting");
    resolve(&mut engine, &mut store.view_mut(), &[(space, "display")], &[(
        "display",
        &[space],
    )]);
    assert!(engine.persistence.get(&saved).is_none(), "replayed once proven");
    assert_eq!(
        engine.persistence.machine().restore(),
        &rift_core::persistence::Restore::Idle
    );
}
