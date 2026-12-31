//! Cursor theme and libinput settings belong to the physical output.
use crate::{
    config::{AccelerationProfile, PointerConfig},
    output::cursor::Cursors,
};
use anyhow::Result;
use smithay::reexports::input::{AccelProfile, Device, DeviceCapability, ScrollMethod};

pub(super) struct Pointer {
    pub(super) cursors: Cursors,
    config: PointerConfig,
    devices: Vec<Device>,
}

impl Pointer {
    pub(super) fn new(config: &PointerConfig, scale: f64) -> Result<Self> {
        Ok(Self {
            cursors: Cursors::new(config, scale)?,
            config: config.clone(),
            devices: Vec::new(),
        })
    }

    pub(super) fn add(&mut self, device: &mut Device) {
        if device.config_tap_finger_count() > 0 {
            let _ = device.config_tap_set_enabled(true);
        }
        if device
            .config_scroll_methods()
            .contains(&ScrollMethod::TwoFinger)
        {
            let _ = device.config_scroll_set_method(ScrollMethod::TwoFinger);
        }
        if device.has_capability(DeviceCapability::Pointer) && device.config_accel_is_available() {
            apply_speed(device, &self.config);
            self.devices.push(device.clone());
        }
    }

    pub(super) fn remove(&mut self, device: &Device) {
        self.devices.retain(|d| d != device);
    }

    pub(super) fn reload(&mut self, config: &PointerConfig, scale: f64) -> Result<()> {
        if self.config == *config {
            return Ok(());
        }
        if self.config.cursor_size != config.cursor_size
            || self.config.cursor_theme != config.cursor_theme
        {
            self.cursors = Cursors::new(config, scale)?;
        }
        for device in &mut self.devices {
            apply_speed(device, config);
        }
        self.config = config.clone();
        Ok(())
    }
}

fn apply_speed(device: &mut Device, config: &PointerConfig) {
    let touchpad = device.config_tap_finger_count() > 0
        || device
            .config_scroll_methods()
            .contains(&ScrollMethod::TwoFinger);
    if !touchpad {
        let _ = device.config_accel_set_profile(match config.mouse_acceleration_profile {
            AccelerationProfile::Adaptive => AccelProfile::Adaptive,
            AccelerationProfile::Flat => AccelProfile::Flat,
        });
    }
    let _ = device.config_accel_set_speed(if touchpad {
        config.touchpad_acceleration
    } else {
        config.mouse_acceleration
    });
}
