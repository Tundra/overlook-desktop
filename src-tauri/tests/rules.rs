//! Added, hidden, removed and uploaded: what the user's choices mean for each chat.

use std::collections::HashSet;

use crm_desktop_lib::rules::{thread_of, ChatFacts, Rules, Verdict};

const ADA: &str = "+15551234567";
const BOB: &str = "+15559876543";
const GRACE: &str = "+15550001111";

fn set(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn direct(guid: &str, handle: &str) -> ChatFacts {
    ChatFacts {
        guid: guid.into(),
        is_group: false,
        members: vec![handle.into()],
        group_id: None,
        original_group_id: None,
    }
}

fn group(guid: &str, members: &[&str], ids: (Option<&str>, Option<&str>)) -> ChatFacts {
    ChatFacts {
        guid: guid.into(),
        is_group: true,
        members: members.iter().map(|m| (*m).to_owned()).collect(),
        group_id: ids.0.map(Into::into),
        original_group_id: ids.1.map(Into::into),
    }
}

fn verdict(rules: &Rules, chats: &[ChatFacts], guid: &str) -> Verdict {
    rules.judge(chats)[guid].clone()
}

#[test]
fn a_group_is_added_as_soon_as_one_member_is() {
    let chats = [
        direct("ada", ADA),
        group("trip", &[ADA, BOB], (None, None)),
        group("work", &[BOB, GRACE], (None, None)),
    ];
    let rules = Rules {
        added_handles: set(&[ADA]),
        ..Rules::default()
    };
    assert!(verdict(&rules, &chats, "ada").added);
    assert!(verdict(&rules, &chats, "trip").added);
    assert!(!verdict(&rules, &chats, "work").added);
}

#[test]
fn a_stored_group_stays_added_after_the_contact_leaves_it() {
    let chats = [group("trip", &[BOB], (None, None)), direct("bob", BOB)];
    let rules = Rules {
        stored_chats: set(&["trip", "bob"]),
        ..Rules::default()
    };
    assert!(verdict(&rules, &chats, "trip").added);
    assert!(
        !verdict(&rules, &chats, "bob").added,
        "a direct chat is added by its handle alone"
    );
}

#[test]
fn a_group_uploads_only_once_the_server_stores_it() {
    let chats = [direct("ada", ADA), group("trip", &[ADA, BOB], (None, None))];
    let mut rules = Rules {
        cloud_storage: true,
        added_handles: set(&[ADA]),
        ..Rules::default()
    };
    assert!(verdict(&rules, &chats, "ada").uploads);
    assert!(!verdict(&rules, &chats, "trip").uploads);
    assert!(verdict(&rules, &chats, "trip").in_feed());

    rules.stored_chats = set(&["trip"]);
    assert!(verdict(&rules, &chats, "trip").uploads);
    rules.cloud_storage = false;
    assert!(!verdict(&rules, &chats, "trip").uploads);
}

#[test]
fn hiding_keeps_the_upload_and_removing_keeps_the_chat_readable() {
    let chats = [direct("ada", ADA), direct("bob", BOB)];
    let rules = Rules {
        cloud_storage: true,
        added_handles: set(&[ADA, BOB]),
        hidden_chats: set(&["ada"]),
        removed_chats: set(&["bob"]),
        ..Rules::default()
    };
    let ada = verdict(&rules, &chats, "ada");
    assert!(ada.hidden() && ada.uploads && ada.in_feed());
    let bob = verdict(&rules, &chats, "bob");
    assert!(!bob.hidden() && !bob.uploads && !bob.in_feed() && bob.added);
}

#[test]
fn a_hidden_person_hides_their_groups_whoever_else_is_in_them() {
    let chats = [
        group("trip", &[ADA, BOB], (None, None)),
        group("work", &[BOB, GRACE], (None, None)),
    ];
    let rules = Rules {
        added_handles: set(&[ADA, BOB]),
        hidden_handles: set(&[ADA]),
        ..Rules::default()
    };
    let trip = verdict(&rules, &chats, "trip");
    assert_eq!(trip.hidden_people, [ADA]);
    assert!(trip.hidden() && !trip.hidden_chat);
    assert!(!verdict(&rules, &chats, "work").hidden());
}

#[test]
fn a_new_chat_of_a_group_follows_the_old_one() {
    let chats = [
        group("newest", &[GRACE], (Some("c"), Some("b"))),
        group("old", &[ADA, BOB], (Some("a"), None)),
        group("newer", &[BOB], (Some("b"), Some("a"))),
        group("other", &[BOB], (Some("z"), None)),
        group("no-ids", &[BOB], (None, None)),
    ];
    let rules = Rules {
        added_handles: set(&[ADA]),
        hidden_chats: set(&["old"]),
        ..Rules::default()
    };
    for guid in ["old", "newer", "newest"] {
        let verdict = verdict(&rules, &chats, guid);
        assert!(verdict.hidden_chat && verdict.added, "{guid}");
    }
    for guid in ["other", "no-ids"] {
        let verdict = verdict(&rules, &chats, guid);
        assert!(!verdict.hidden_chat && !verdict.added, "{guid}");
    }

    let mut thread = thread_of(&chats, "newer");
    thread.sort();
    assert_eq!(thread, ["newer", "newest", "old"]);
    assert_eq!(thread_of(&chats, "no-ids"), ["no-ids"]);
    assert_eq!(thread_of(&chats, "gone"), ["gone"]);
}
