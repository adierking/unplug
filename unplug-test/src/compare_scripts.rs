use log::debug;
use unplug::event::Script;
use unplug::event::serialize::{SerializeEvent, SerializedValue, SimpleSerializer};

/// Throws an assertion failure if two scripts do not structurally match. Pointers inside scripts
/// will be ignored.
pub fn assert_scripts_match(script1: &Script, script2: &Script) {
    assert_eq!(script1.len(), script2.len());
    for ((id1, block1), (id2, block2)) in script1.iter_blocks().zip(script2.iter_blocks()) {
        let mut ser1 = SimpleSerializer::new();
        let mut ser2 = SimpleSerializer::new();
        block1.contents.serialize(&mut ser1).unwrap();
        block2.contents.serialize(&mut ser2).unwrap();
        let values1 = ser1.into_values();
        let values2 = ser2.into_values();
        for (left, right) in values1.into_iter().zip(values2) {
            if !matches!(
                (&left, &right),
                (SerializedValue::Pointer(_), SerializedValue::Pointer(_))
            ) {
                assert_eq!(left, right, "block1: {id1:?}, block2: {id2:?}");
            }
        }
    }
    debug!("Compared {} blocks", script1.len());
}
