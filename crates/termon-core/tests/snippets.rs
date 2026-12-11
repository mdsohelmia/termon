//! Saved commands, through the core and the database.

use futures_lite::future::block_on;
use termon_core::{AppCore, CoreError, PasswordChange, SnippetDraft, SnippetField, for_host};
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

fn draft(name: &str, hosts: Vec<HostId>) -> SnippetDraft {
    SnippetDraft {
        name: name.into(),
        body: "df -h".into(),
        hosts,
        ..SnippetDraft::default()
    }
}

#[test]
fn snippets_save_list_by_name_and_follow_their_hosts() {
    let core = AppCore::start_in_memory().unwrap();
    let snippets = core.snippets();
    let web = add_host(&core, "web");
    let gone = add_host(&core, "gone");

    block_on(snippets.save(None, draft("zz global", vec![]))).unwrap();
    let id = block_on(snippets.save(None, draft("Web disk", vec![web]))).unwrap();
    // A host deleted while the form was open is dropped, not an error.
    block_on(core.hosts().delete(gone)).unwrap();
    block_on(snippets.save(None, draft("a gone", vec![gone]))).unwrap();

    let all = block_on(snippets.list()).unwrap();
    let names: Vec<_> = all.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["a gone", "Web disk", "zz global"]);
    assert!(all[0].is_global());
    let web_first: Vec<_> = for_host(&all, Some(web), None)
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(web_first, ["Web disk", "a gone", "zz global"]);

    let Err(CoreError::InvalidSnippet(errors)) =
        block_on(snippets.save(Some(id), draft("", vec![])))
    else {
        panic!("an empty name is refused")
    };
    assert_eq!(errors[0].field, SnippetField::Name);

    block_on(snippets.delete(id)).unwrap();
    assert_eq!(block_on(snippets.list()).unwrap().len(), 2);
}
