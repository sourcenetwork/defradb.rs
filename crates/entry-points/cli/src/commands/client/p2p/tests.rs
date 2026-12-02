//! P2P command unit tests

use super::replicator::P2pReplicatorCommand;

#[test]
fn test_p2p_replicator_forget_parses() {
    use clap::Parser;

    #[derive(Parser)]
    struct Wrap {
        #[command(subcommand)]
        command: P2pReplicatorCommand,
    }

    let wrap = Wrap::parse_from(["replicator", "forget", "peer-123"]);
    let P2pReplicatorCommand::Forget(args) = wrap.command else {
        panic!("expected forget subcommand");
    };
    assert_eq!(args.peer_id, "peer-123");
}

#[test]
fn test_p2p_manage_collection_add_parses() {
    use clap::Parser;

    use super::manage::{P2pManageCollectionCommand, P2pManageCommand};
    use super::P2pCommand;

    #[derive(Parser)]
    struct Wrap {
        #[command(subcommand)]
        cmd: P2pCommand,
    }

    let wrap = Wrap::parse_from([
        "p2p",
        "manage",
        "collection",
        "add",
        "--target",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000",
        "--identity",
        "deadbeef",
        "Users",
        "Posts",
    ]);

    let P2pCommand::Manage(manage) = wrap.cmd else {
        panic!("expected manage subcommand");
    };
    let P2pManageCommand::Collection(collection) = manage.command else {
        panic!("expected collection subcommand");
    };
    let P2pManageCollectionCommand::Add(add) = collection.command else {
        panic!("expected add subcommand");
    };
    assert_eq!(
        add.target.target,
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000"
    );
    assert_eq!(add.target.identity.as_deref(), Some("deadbeef"));
    assert_eq!(add.collection_ids, vec!["Users", "Posts"]);
}

#[test]
fn test_p2p_manage_replicator_add_parses() {
    use clap::Parser;

    use super::manage::{P2pManageCommand, P2pManageReplicatorCommand};
    use super::P2pCommand;

    #[derive(Parser)]
    struct Wrap {
        #[command(subcommand)]
        cmd: P2pCommand,
    }

    let wrap = Wrap::parse_from([
        "p2p",
        "manage",
        "replicator",
        "add",
        "--target",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9000",
        "--identity",
        "deadbeef",
        "--address",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@127.0.0.1:9001",
        "Users",
    ]);

    let P2pCommand::Manage(manage) = wrap.cmd else {
        panic!("expected manage subcommand");
    };
    let P2pManageCommand::Replicator(replicator) = manage.command else {
        panic!("expected replicator subcommand");
    };
    let P2pManageReplicatorCommand::Add(add) = replicator.command else {
        panic!("expected add subcommand");
    };
    assert_eq!(
        add.address,
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@127.0.0.1:9001"
    );
    assert_eq!(add.collection_ids, vec!["Users"]);
}

#[test]
fn test_p2p_disconnect_parses_every_address() {
    use clap::Parser;

    use super::P2pCommand;

    #[derive(Parser)]
    struct Wrap {
        #[command(subcommand)]
        cmd: P2pCommand,
    }

    let wrap = Wrap::parse_from([
        "p2p",
        "disconnect",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@1.2.3.4:1",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:2",
    ]);
    let P2pCommand::Disconnect(args) = wrap.cmd else {
        panic!("expected disconnect subcommand");
    };
    assert_eq!(
        args.addresses,
        [
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@1.2.3.4:1",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c@1.2.3.4:2"
        ]
    );
}
