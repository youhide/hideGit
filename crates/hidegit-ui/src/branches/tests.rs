//! What a row says before it is drawn.

use super::*;

#[test]
fn drift_shows_only_the_side_there_is() {
    let of = |ahead, behind| drift(Some(Divergence { ahead, behind }));
    assert_eq!(of(2, 1).as_deref(), Some("↑2 ↓1"));
    assert_eq!(of(0, 3).as_deref(), Some("↓3"));
    assert_eq!(of(0, 0), None, "level with its upstream");
    assert_eq!(drift(None), None, "tracks nothing");
}

#[test]
fn a_branch_is_held_only_by_another_worktree_on_it() {
    let state = crate::sample::repository();
    let repo = &state.app.repos[0];
    let Head::Branch { name, .. } = &repo.head else {
        panic!("the sample is on a branch");
    };
    let on_it = |is_current| Worktree {
        path: "/there".into(),
        head: Some(repo.head.clone()),
        is_current,
        is_main: false,
        locked: None,
        prunable: false,
    };
    assert!(!held_elsewhere(&[on_it(true)], &name.full));
    assert!(held_elsewhere(&[on_it(true), on_it(false)], &name.full));
    assert!(!held_elsewhere(&[on_it(false)], "refs/heads/another"));
}
