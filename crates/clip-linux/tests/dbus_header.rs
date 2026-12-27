#![cfg(target_os = "linux")]

use zbus5::{
    message::{Flags, Header},
    zvariant::{
        LE,
        serialized::{Context, Data},
    },
};

// A little-endian reply with a future field followed by the standard reply serial.
fn reply(field: u8, flags: u8) -> Data<'static, 'static> {
    let bytes = [
        b'l', 2, flags, 1, 0, 0, 0, 0, 1, 0, 0, 0, 16, 0, 0, 0, field, 1, b'u', 0, 7, 0, 0, 0, 5,
        1, b'u', 0, 42, 0, 0, 0,
    ];
    Data::new(bytes.to_vec(), Context::new_dbus(LE, 0))
}

#[test]
fn gpui_dbus_ignores_future_fields_and_only_unknown_flag_bits() -> Result<(), zbus5::zvariant::Error>
{
    for field in [10, 128, 255] {
        let data = reply(field, 0x82);
        let (header, consumed) = data.deserialize::<Header<'_>>()?;
        assert_eq!(consumed, 32);
        assert_eq!(header.primary().flags(), Flags::NoAutoStart);
        assert_eq!(header.reply_serial().map(u32::from), Some(42));
    }
    Ok(())
}

#[test]
fn gpui_dbus_rejects_reserved_zero_and_wrong_known_types() {
    for code in [0, 1] {
        assert!(reply(code, 0).deserialize::<Header<'_>>().is_err());
    }
}
