use std::path::Path;

use berth::identity_for_root;

#[test]
fn identity_is_the_directory_name_plus_eight_hex_digits_of_the_path_hash() {
    // printf '%s' /home/dev/berth | sha256sum
    assert_eq!(identity_for_root(Path::new("/home/dev/berth")), "berth-4744f0fb");
}

#[test]
fn characters_outside_letters_digits_dot_underscore_and_dash_are_replaced() {
    // printf '%s' '/home/dev/my tree!' | sha256sum
    assert_eq!(
        identity_for_root(Path::new("/home/dev/my tree!")),
        "my_tree_-b7bf8ad0"
    );
    // The same command for /srv/a.b_c-D9 and for /srv/é
    assert_eq!(identity_for_root(Path::new("/srv/a.b_c-D9")), "a.b_c-D9-e8266e8b");
    assert_eq!(identity_for_root(Path::new("/srv/é")), "_-31ea0989");
}

#[test]
fn two_worktrees_with_the_same_directory_name_get_different_identities() {
    assert_ne!(
        identity_for_root(Path::new("/a/tree")),
        identity_for_root(Path::new("/b/tree"))
    );
}
