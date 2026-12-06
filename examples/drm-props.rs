//! 実機DRMのconnector/CRTC propertyを列挙する診断ツール (D-3調査用)。
//!
//!   cargo run --release --features drm --example drm-props -- /dev/dri/card1
//!
//! `__ROTATION` (CRTC) と `panel_orientation` (connector) が存在するか、
//! 現在の値は何かを表示する。

use std::{
    fs::OpenOptions,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
};

use smithay::reexports::drm::{
    control::{property, Device as ControlDevice, ResourceHandle},
    Device,
};

/// DRM device nodeの薄いラッパ (drm crateは `Device` traitの実装を要求する)。
struct Card(std::fs::File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Device for Card {}

impl ControlDevice for Card {}

impl AsRawFd for Card {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0.as_raw_fd()
    }
}

/// property 1件の表示情報。
struct PropInfo {
    name: String,
    value_type: property::ValueType,
    raw: u64,
}

fn dump_properties(device: &Card, handle: impl ResourceHandle, label: &str) -> Vec<PropInfo> {
    let mut out = Vec::new();
    let Ok(props) = device.get_properties(handle) else {
        println!("  {label}: (failed to read properties)");
        return out;
    };
    for (prop_handle, raw) in props.iter() {
        let Ok(info) = device.get_property(*prop_handle) else {
            continue;
        };
        let name = info.name().to_string_lossy().to_string();
        let value_type = info.value_type();
        let converted = value_type.convert_value(*raw);
        let detail = match converted {
            property::Value::UnsignedRange(v) => format!("{v}"),
            property::Value::SignedRange(v) => format!("{v}"),
            property::Value::Bitmask(v) => format!("0x{v:x}"),
            property::Value::Boolean(v) => format!("{v}"),
            property::Value::Blob(v) => format!("blob({v})"),
            property::Value::Enum(v) => match v {
                Some(v) => format!("{} ({})", v.name().to_string_lossy(), v.value()),
                None => "enum(?)".to_string(),
            },
            property::Value::Object(v) => format!("object({v:?})"),
            _ => "object".to_string(),
            property::Value::Unknown(v) => format!("raw({v})"),
        };
        println!("  {label}: {name} = {detail} [type={value_type:?}]");
        out.push(PropInfo {
            name,
            value_type,
            raw: *raw,
        });
    }
    out
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/dev/dri/card1".to_string());
    let file = match OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("failed to open {path}: {error}");
            std::process::exit(1);
        }
    };
    let device = Card(file);
    let resources = match device.resource_handles() {
        Ok(resources) => resources,
        Err(error) => {
            eprintln!("failed to enumerate resources: {error}");
            std::process::exit(1);
        }
    };

    println!("=== connectors ===");
    for &conn in resources.connectors() {
        let Ok(info) = device.get_connector(conn, false) else {
            continue;
        };
        println!(
            "connector {:?} ({}): state={:?}",
            conn,
            format!("{}-{}", info.interface().as_str(), info.interface_id()),
            info.state()
        );
        let props = dump_properties(&device, conn, "connector");
        for prop in &props {
            if prop.name.contains("panel_orientation") {
                println!(
                    "  >>> panel_orientation found: {} = raw({}) [type={:?}]",
                    prop.name, prop.raw, prop.value_type
                );
            }
        }
    }

    println!("=== crtcs ===");
    for &crtc_handle in resources.crtcs() {
        println!("crtc {crtc_handle:?}");
        let props = dump_properties(&device, crtc_handle, "crtc");
        for prop in &props {
            if prop.name.contains("ROTATION") {
                println!(
                    "  >>> ROTATION property found: {} = raw({}) [type={:?}]",
                    prop.name, prop.raw, prop.value_type
                );
            }
        }
    }

    println!("=== planes ===");
    match device.plane_handles() {
        Ok(planes) => {
            for plane in planes {
                println!("plane {plane:?}");
                dump_properties(&device, plane, "plane");
            }
        }
        Err(error) => println!("(failed to enumerate planes: {error})"),
    }
}
