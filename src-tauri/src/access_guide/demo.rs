//! Shows the drag before the user does it: a copy of the app glides into the list and its switch
//! turns on, over and over. It is drawn in a window that ignores the mouse.

use std::f64::consts::PI;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSColor, NSImage, NSView, NSWorkspace};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSString, NSValue};
use objc2_quartz_core::{CAKeyframeAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction};

use super::geometry::center;

const LOOP_SECONDS: f64 = 3.4;
/// Moments in the loop, as fractions of it.
const APPEARED: f64 = 0.06;
const LIFTED: f64 = 0.12;
const LANDED: f64 = 0.42;
const SWITCHED: f64 = 0.52;
const LEAVING: f64 = 0.80;
const GONE: f64 = 0.87;

const GHOST: CGSize = CGSize::new(92.0, 50.0);
const ICON: f64 = 30.0;
const SWITCH: CGSize = CGSize::new(30.0, 18.0);
const KNOB: f64 = 14.0;

pub struct Demo {
    root: Retained<CALayer>,
    highlight: Retained<CALayer>,
    ghost: Retained<CALayer>,
    switch: Retained<CALayer>,
    knob: Retained<CALayer>,
}

impl Demo {
    #[allow(unsafe_code)]
    pub fn new(view: &NSView, icon: &NSImage) -> Self {
        let root = CALayer::new();
        view.setLayer(Some(&root));
        view.setWantsLayer(true);

        let accent = NSColor::systemBlueColor();
        let highlight = CALayer::new();
        highlight.setCornerRadius(12.0);
        highlight.setBorderWidth(2.5);
        highlight.setBorderColor(Some(&accent.CGColor()));
        highlight.setBackgroundColor(Some(&accent.colorWithAlphaComponent(0.14).CGColor()));
        root.addSublayer(&highlight);

        let ghost = CALayer::new();
        ghost.setBounds(CGRect::new(CGPoint::ZERO, GHOST));
        ghost.setCornerRadius(14.0);
        ghost.setBackgroundColor(Some(&gray(0.22).CGColor()));
        ghost.setShadowOpacity(0.35);
        ghost.setShadowRadius(12.0);
        ghost.setShadowOffset(CGSize::new(0.0, -4.0));
        ghost.setOpacity(0.0);
        root.addSublayer(&ghost);

        let picture = CALayer::new();
        picture.setFrame(CGRect::new(
            CGPoint::new(10.0, (GHOST.height - ICON) / 2.0),
            CGSize::new(ICON, ICON),
        ));
        // SAFETY: CALayer documents NSImage as a kind of contents on macOS.
        unsafe { picture.setContents(Some(icon)) };
        ghost.addSublayer(&picture);

        let switch = CALayer::new();
        switch.setFrame(CGRect::new(
            CGPoint::new(
                GHOST.width - SWITCH.width - 12.0,
                (GHOST.height - SWITCH.height) / 2.0,
            ),
            SWITCH,
        ));
        switch.setCornerRadius(SWITCH.height / 2.0);
        switch.setBackgroundColor(Some(&gray(0.42).CGColor()));
        ghost.addSublayer(&switch);

        let knob = CALayer::new();
        knob.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(KNOB, KNOB)));
        knob.setPosition(knob_position(false));
        knob.setCornerRadius(KNOB / 2.0);
        knob.setBackgroundColor(Some(&NSColor::whiteColor().CGColor()));
        switch.addSublayer(&knob);

        Self {
            root,
            highlight,
            ghost,
            switch,
            knob,
        }
    }

    /// Text and edges are drawn at the screen's own resolution.
    pub fn set_scale(&self, scale: f64) {
        for layer in [
            &self.root,
            &self.highlight,
            &self.ghost,
            &self.switch,
            &self.knob,
        ] {
            layer.setContentsScale(scale);
        }
    }

    /// Both places are in the coordinates of the view this is drawn in.
    pub fn play(&self, from: NSPoint, list: NSRect) {
        self.stop();
        self.highlight.setFrame(list);
        self.highlight.setHidden(false);
        if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
            return;
        }
        let to = center(list);

        add(&self.ghost, "position", &travel(from, to));
        add(
            &self.ghost,
            "opacity",
            &numbers(
                "opacity",
                &[0.0, 1.0, 1.0, 0.0, 0.0],
                &[0.0, APPEARED, LEAVING, GONE, 1.0],
            ),
        );
        add(
            &self.ghost,
            "scale",
            &numbers(
                "transform.scale",
                &[0.95, 1.0, 1.06, 1.0, 1.0, 0.97, 0.97],
                &[0.0, APPEARED, LIFTED, LANDED, LEAVING, GONE, 1.0],
            ),
        );
        add(&self.switch, "color", &switch_color());
        add(
            &self.knob,
            "position",
            &numbers(
                "position.x",
                &[
                    knob_position(false).x,
                    knob_position(false).x,
                    knob_position(true).x,
                    knob_position(true).x,
                ],
                &[0.0, LANDED, SWITCHED, 1.0],
            ),
        );
        add(
            &self.highlight,
            "opacity",
            &numbers(
                "opacity",
                &[0.45, 0.45, 1.0, 1.0, 0.45, 0.45],
                &[0.0, LIFTED, LANDED, LEAVING, GONE, 1.0],
            ),
        );
    }

    /// While the user drags the real thing, only the destination stays lit.
    pub fn show_target_only(&self) {
        self.ghost.removeAllAnimations();
        self.highlight.removeAllAnimations();
    }

    pub fn stop(&self) {
        self.show_target_only();
        self.switch.removeAllAnimations();
        self.knob.removeAllAnimations();
        self.highlight.setHidden(true);
    }
}

fn gray(white: f64) -> Retained<NSColor> {
    NSColor::colorWithWhite_alpha(white, 1.0)
}

fn knob_position(on: bool) -> CGPoint {
    let inset = SWITCH.height / 2.0;
    CGPoint::new(if on { SWITCH.width - inset } else { inset }, inset)
}

/// A slight arc, the way a hand moves.
fn travel(from: NSPoint, to: NSPoint) -> Retained<CAKeyframeAnimation> {
    const STEPS: u8 = 12;
    let bend = ((to.y - from.y).abs() * 0.12).min(28.0);
    let mut points = vec![from, from];
    let mut times = vec![0.0, LIFTED];
    for step in 1..=STEPS {
        let progress = f64::from(step) / f64::from(STEPS);
        let eased = ease_in_out(progress);
        points.push(NSPoint::new(
            from.x + (to.x - from.x) * eased + bend * (eased * PI).sin(),
            from.y + (to.y - from.y) * eased,
        ));
        times.push(LIFTED + (LANDED - LIFTED) * progress);
    }
    points.push(to);
    times.push(1.0);
    // SAFETY: a point is plain data, copied into the value.
    #[allow(unsafe_code)]
    let values: Vec<_> = points
        .into_iter()
        .map(|point| unsafe { NSValue::valueWithPoint(point) })
        .collect();
    keyframes("position", &NSArray::from_retained_slice(&values), &times)
}

fn ease_in_out(t: f64) -> f64 {
    if t < 0.5 {
        8.0 * t.powi(4)
    } else {
        1.0 - (-2.0 * t + 2.0).powi(4) / 2.0
    }
}

fn numbers(key: &str, values: &[f64], times: &[f64]) -> Retained<CAKeyframeAnimation> {
    let values: Vec<_> = values.iter().map(|v| NSNumber::new_f64(*v)).collect();
    let animation = keyframes(key, &NSArray::from_retained_slice(&values), times);
    let ease = CAMediaTimingFunction::functionWithControlPoints(0.23, 1.0, 0.32, 1.0);
    let easing: Vec<_> = times.iter().skip(1).map(|_| ease.clone()).collect();
    animation.setTimingFunctions(Some(&NSArray::from_retained_slice(&easing)));
    animation
}

fn switch_color() -> Retained<CAKeyframeAnimation> {
    let off = gray(0.42).CGColor();
    let on = NSColor::systemBlueColor().CGColor();
    let colors: Vec<&AnyObject> = [&off, &off, &on, &on]
        .into_iter()
        .map(|color| AsRef::<AnyObject>::as_ref(&**color))
        .collect();
    keyframes(
        "backgroundColor",
        &NSArray::from_slice(&colors),
        &[0.0, LANDED, SWITCHED, 1.0],
    )
}

#[allow(unsafe_code)]
fn keyframes<T: objc2::Message>(
    key: &str,
    values: &NSArray<T>,
    times: &[f64],
) -> Retained<CAKeyframeAnimation> {
    let animation = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    // SAFETY: every caller passes the value type of the property it names.
    unsafe { animation.setValues(Some(values.cast_unchecked())) };
    let times: Vec<_> = times.iter().map(|t| NSNumber::new_f64(*t)).collect();
    animation.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
    animation
}

fn add(layer: &CALayer, name: &str, animation: &CAKeyframeAnimation) {
    animation.setDuration(LOOP_SECONDS);
    animation.setRepeatCount(f32::INFINITY);
    layer.addAnimation_forKey(animation, Some(&NSString::from_str(name)));
}
