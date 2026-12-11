//! The saved window layout, through the core and the database.

use futures_lite::future::block_on;
use termon_core::{AppCore, Layout, LayoutNode, PasswordChange, SplitAxis};
use termon_hosts::{HostDraft, HostId};

fn add_host(core: &AppCore, name: &str) -> HostId {
    let draft = HostDraft {
        name: name.into(),
        hostname: "example.com".into(),
        port: "22".into(),
        username: "me".into(),
        ..HostDraft::default()
    };
    block_on(core.hosts().create(draft, PasswordChange::Keep))
        .unwrap()
        .id
}

#[test]
fn layouts_come_back_without_deleted_hosts() {
    let core = AppCore::start_in_memory().unwrap();
    assert_eq!(block_on(core.layouts().load()).unwrap(), Layout::default());
    let (web, db) = (add_host(&core, "web"), add_host(&core, "db"));
    let pane = |host| LayoutNode::Pane {
        host,
        files_only: false,
    };
    let layout = Layout {
        tabs: vec![
            LayoutNode::Split {
                axis: SplitAxis::Horizontal,
                children: vec![pane(web), pane(db)],
                sizes: vec![0.6, 0.4],
            },
            pane(db),
        ],
        active: 2,
    };
    block_on(core.layouts().save(&layout)).unwrap();
    assert_eq!(block_on(core.layouts().load()).unwrap(), layout);

    block_on(core.hosts().delete(db)).unwrap();
    let restored = block_on(core.layouts().load()).unwrap();
    assert_eq!(restored.tabs, vec![pane(web)]);
    assert_eq!(restored.active, 0);
}
