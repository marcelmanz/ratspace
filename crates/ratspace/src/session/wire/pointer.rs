//! Translate native events once, then reuse the compositor's normal input path.
use serde::{Deserialize, Serialize};
use smithay::backend::{input::*, winit::WinitVirtualDevice};

#[derive(Debug, Serialize, Deserialize)]
pub enum Pointer {
    Motion(Timed<[f64; 2]>),
    Button(Timed<Button>),
    Scroll(Timed<Scroll>),
    PinchBegin(Timed<u32>),
    PinchUpdate(Timed<f64>),
    PinchEnd(Timed<bool>),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Timed<T> {
    pub time: u64,
    pub data: T,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Button {
    pub code: u32,
    pub pressed: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Scroll {
    #[serde(with = "Source")]
    source: AxisSource,
    amount: [Option<f64>; 2],
    v120: [Option<f64>; 2],
    inverted: [bool; 2],
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "AxisSource")]
enum Source {
    Finger,
    Continuous,
    Wheel,
    WheelTilt,
}

impl Pointer {
    pub fn capture<I: InputBackend>(
        event: InputEvent<I>,
        (x, y): (f64, f64),
        (w, h): (f64, f64),
    ) -> Option<Self> {
        Some(match event {
            InputEvent::PointerMotionAbsolute { event } => Self::Motion(Timed {
                time: event.time(),
                data: [event.x_transformed(1), event.y_transformed(1)],
            }),
            InputEvent::PointerMotion { event } => Self::Motion(Timed {
                time: event.time(),
                data: [
                    ((x + event.delta_x()) / w).clamp(0., 1.),
                    ((y + event.delta_y()) / h).clamp(0., 1.),
                ],
            }),
            InputEvent::PointerButton { event } => Self::button(
                event.time(),
                event.button_code(),
                event.state() == ButtonState::Pressed,
            ),
            InputEvent::PointerAxis { event } => {
                let axes = [Axis::Vertical, Axis::Horizontal];
                Self::Scroll(Timed {
                    time: event.time(),
                    data: Scroll {
                        source: event.source(),
                        amount: axes.map(|a| event.amount(a)),
                        v120: axes.map(|a| event.amount_v120(a)),
                        inverted: axes.map(|a| {
                            event.relative_direction(a) == AxisRelativeDirection::Inverted
                        }),
                    },
                })
            }
            InputEvent::GesturePinchBegin { event } => Self::PinchBegin(Timed {
                time: event.time(),
                data: event.fingers(),
            }),
            InputEvent::GesturePinchUpdate { event } => Self::PinchUpdate(Timed {
                time: event.time(),
                data: event.scale(),
            }),
            InputEvent::GesturePinchEnd { event } => Self::PinchEnd(Timed {
                time: event.time(),
                data: event.cancelled(),
            }),
            _ => return None,
        })
    }

    pub fn position(x: f64, y: f64) -> Self {
        Self::Motion(Timed {
            time: 0,
            data: [x, y],
        })
    }

    pub fn button(time: u64, code: u32, pressed: bool) -> Self {
        Self::Button(Timed {
            time,
            data: Button { code, pressed },
        })
    }

    pub fn event(self) -> InputEvent<Remote> {
        match self {
            Self::Motion(event) => InputEvent::PointerMotionAbsolute { event },
            Self::Button(event) => InputEvent::PointerButton { event },
            Self::Scroll(event) => InputEvent::PointerAxis { event },
            Self::PinchBegin(event) => InputEvent::GesturePinchBegin { event },
            Self::PinchUpdate(event) => InputEvent::GesturePinchUpdate { event },
            Self::PinchEnd(event) => InputEvent::GesturePinchEnd { event },
        }
    }
}

pub struct Remote;

impl InputBackend for Remote {
    type Device = WinitVirtualDevice;
    type PointerMotionAbsoluteEvent = Timed<[f64; 2]>;
    type PointerButtonEvent = Timed<Button>;
    type PointerAxisEvent = Timed<Scroll>;
    type GesturePinchBeginEvent = Timed<u32>;
    type GesturePinchUpdateEvent = Timed<f64>;
    type GesturePinchEndEvent = Timed<bool>;
    type SpecialEvent = ();
    type KeyboardKeyEvent = UnusedEvent;
    type PointerMotionEvent = UnusedEvent;
    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;
    type TouchDownEvent = UnusedEvent;
    type TouchUpEvent = UnusedEvent;
    type TouchMotionEvent = UnusedEvent;
    type TouchCancelEvent = UnusedEvent;
    type TouchFrameEvent = UnusedEvent;
    type TabletToolAxisEvent = UnusedEvent;
    type TabletToolProximityEvent = UnusedEvent;
    type TabletToolTipEvent = UnusedEvent;
    type TabletToolButtonEvent = UnusedEvent;
    type SwitchToggleEvent = UnusedEvent;
}

impl<T> Event<Remote> for Timed<T> {
    fn time(&self) -> u64 {
        self.time
    }

    fn device(&self) -> WinitVirtualDevice {
        WinitVirtualDevice
    }
}

impl PointerMotionAbsoluteEvent<Remote> for Timed<[f64; 2]> {}

impl AbsolutePositionEvent<Remote> for Timed<[f64; 2]> {
    fn x(&self) -> f64 {
        self.data[0]
    }

    fn y(&self) -> f64 {
        self.data[1]
    }

    fn x_transformed(&self, w: i32) -> f64 {
        self.x() * f64::from(w)
    }

    fn y_transformed(&self, h: i32) -> f64 {
        self.y() * f64::from(h)
    }
}

impl PointerButtonEvent<Remote> for Timed<Button> {
    fn button_code(&self) -> u32 {
        self.data.code
    }

    fn state(&self) -> ButtonState {
        if self.data.pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        }
    }
}

impl PointerAxisEvent<Remote> for Timed<Scroll> {
    fn amount(&self, a: Axis) -> Option<f64> {
        self.data.amount[a as usize]
    }

    fn amount_v120(&self, a: Axis) -> Option<f64> {
        self.data.v120[a as usize]
    }

    fn source(&self) -> AxisSource {
        self.data.source
    }

    fn relative_direction(&self, a: Axis) -> AxisRelativeDirection {
        if self.data.inverted[a as usize] {
            AxisRelativeDirection::Inverted
        } else {
            AxisRelativeDirection::Identical
        }
    }
}

impl GestureBeginEvent<Remote> for Timed<u32> {
    fn fingers(&self) -> u32 {
        self.data
    }
}

impl GesturePinchBeginEvent<Remote> for Timed<u32> {}

impl GestureEndEvent<Remote> for Timed<bool> {
    fn cancelled(&self) -> bool {
        self.data
    }
}

impl GesturePinchEndEvent<Remote> for Timed<bool> {}

impl GesturePinchUpdateEvent<Remote> for Timed<f64> {
    fn scale(&self) -> f64 {
        self.data
    }

    fn delta_x(&self) -> f64 {
        0.
    }

    fn delta_y(&self) -> f64 {
        0.
    }

    fn rotation(&self) -> f64 {
        0.
    }
}
