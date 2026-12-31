//! The three local view settings: names, defaults, refusals and the
//! `IsMaterialized` flag they replace.

use schema::{CollectionVersion, ViewHeadMerge, ViewSetting, ViewSourceRetention, ViewStorage};

#[test]
fn each_name_parses_back_to_its_value() {
    for value in ViewStorage::ALL {
        assert_eq!(ViewStorage::parse(value.name()), Some(*value));
    }
    for value in ViewHeadMerge::ALL {
        assert_eq!(ViewHeadMerge::parse(value.name()), Some(*value));
    }
    for value in ViewSourceRetention::ALL {
        assert_eq!(ViewSourceRetention::parse(value.name()), Some(*value));
    }
}

#[test]
fn the_defaults_are_as_the_requirements_say() {
    assert_eq!(ViewStorage::default(), ViewStorage::Materialized);
    assert_eq!(ViewStorage::ADDED, ViewStorage::Dagless);
    assert_eq!(ViewStorage::RECEIVED, ViewStorage::OnDemand);
    assert_eq!(ViewHeadMerge::default(), ViewHeadMerge::Off);
    assert_eq!(
        ViewSourceRetention::default(),
        ViewSourceRetention::NoHistory
    );
}

#[test]
fn a_value_outside_the_enum_is_refused_naming_every_allowed_name() {
    assert_eq!(
        ViewStorage::patch_refusal("Cached"),
        "ViewStorage 'Cached' is not one of Dagless, OnDemand, Materialized"
    );
    assert_eq!(
        ViewHeadMerge::patch_refusal("Always"),
        "ViewHeadMerge 'Always' is not one of Off, ReExecute"
    );
    assert_eq!(
        ViewSourceRetention::directive_refusal("All"),
        "invalid @sourceRetention mode 'All': expected one of PreserveHistory, NoHistory"
    );
}

#[test]
fn settings_are_written_as_their_names() {
    let mut view = CollectionVersion::new("UserView", "v", "c", Vec::new());
    view.view_storage = ViewStorage::OnDemand;
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["ViewStorage"], "OnDemand");
    assert_eq!(json["ViewHeadMerge"], "Off");
    assert_eq!(json["ViewSourceRetention"], "NoHistory");
    assert!(json.get("IsMaterialized").is_none());
    let read: CollectionVersion = serde_json::from_value(json).unwrap();
    assert_eq!(read.view_storage, ViewStorage::OnDemand);
}

#[test]
fn a_stored_is_materialized_flag_reads_as_view_storage() {
    let mut json = serde_json::to_value(CollectionVersion::new("V", "v", "c", Vec::new())).unwrap();
    let members = json.as_object_mut().unwrap();
    members.remove("ViewStorage");
    for (flag, storage) in [
        (true, ViewStorage::Materialized),
        (false, ViewStorage::OnDemand),
    ] {
        members.insert("IsMaterialized".into(), flag.into());
        let read: CollectionVersion =
            serde_json::from_value(serde_json::Value::Object(members.clone())).unwrap();
        assert_eq!(read.view_storage, storage);
    }
}
