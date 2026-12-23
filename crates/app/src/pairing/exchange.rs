//! The ceiling carrier handles the reel. The lower arm holds the leader
//! under tension until it is attached to the replacement winding.
use super::{FILM_SPEED, Layout, PITCH, SUPPLY, TAKE_UP, plate};
use gpui::{Div, RenderImage, Transformation, div, img, prelude::*, px, radians, rgb, size};
use std::f32::consts::PI;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

type Point = (f32, f32);
const BASE: Point = (510., -130.);
const HUB: Point = (221., 321.);
const LINK: f32 = 310.;
const PISTON: f32 = 274.;
const FEED_BASE: Point = (-70., 610.);
const FEED_LINK: f32 = 164.;
const FEED_PISTON: f32 = 168.;
// Inside the outer turn of film, on the line leading down to the guide.
const CONTACT: Point = (153., 340.);
const PARK: Point = (71., 420.);
const STOW: Point = (-150., 555.);
const LIFT: f32 = 3.15;
const SEATED: f32 = 6.55;
const RESTART: f32 = 7.65;
// Left, top, width and height of the patch in plate pixels.
pub(super) const PATCH: (u32, u32, u32, u32) = (132, 236, 176, 288);
pub(super) static EMPTY: LazyLock<Arc<RenderImage>> =
    LazyLock::new(|| plate(include_bytes!("spindle.jpg")));

/// Whether the supply reel is off the spindle at this point of the exchange.
pub(super) fn reel_lifted(elapsed: f32) -> bool {
    Threader::at(elapsed).detached
}

/// The film path outlives a single scene. The idle transport runs on the
/// compositor clock, so a reel change takes over at the distance reached
/// there, and the idle transport continues from where the change stopped.
#[derive(Clone, Copy, Default)]
pub struct Reels {
    /// Film distance of the idle transport ahead of the compositor clock.
    pub(super) offset: f64,
    /// Distance before the change began, and the last time drawn in it.
    change: Option<(f64, f32)>,
}

impl Reels {
    pub(super) fn follow(&mut self, clock: f64, exchange: Option<f32>) {
        let run = |t| f64::from(Pose::at(t).distance);
        match (exchange, self.change) {
            (Some(t), None) => self.change = Some((clock + self.offset - run(t), t)),
            (Some(t), Some((base, _))) => self.change = Some((base, t)),
            (None, Some((base, t))) => {
                self.offset = base + run(t) - clock;
                self.change = None;
            }
            (None, None) => {}
        }
    }

    fn base(self) -> f64 {
        self.change.map_or(self.offset, |(base, _)| base)
    }
}

/// The player reports its position with each film frame at best. Run between
/// those reports, and lean towards them instead of stepping.
#[derive(Default)]
pub struct ReelClock(Option<(Instant, f32)>);

impl ReelClock {
    pub fn follow(&mut self, now: Instant, reported: Option<f32>, running: bool) -> Option<f32> {
        let time = reported.map(|reported| {
            let Some((at, last)) = self.0 else { return reported };
            let dt = now.saturating_duration_since(at).as_secs_f32();
            let guess = if running { last + dt.min(0.25) } else { last };
            if (reported - guess).abs() > 0.5 {
                // A seek, not a late report.
                reported
            } else if running {
                (guess + (reported - guess) * (dt * 4.).min(1.)).clamp(last, 10.)
            } else {
                last
            }
        });
        self.0 = time.map(|time| (now, time));
        time
    }
}

pub(super) fn turn(distance: f64, roll: f32) -> f32 {
    (distance / f64::from(roll)).rem_euclid(std::f64::consts::TAU) as f32
}

pub(super) fn pitch(distance: f64) -> f32 {
    (distance.rem_euclid(f64::from(PITCH)) / f64::from(PITCH)) as f32
}

fn ease(t: f32, from: f32, to: f32) -> f32 {
    let v = ((t - from) / (to - from)).clamp(0., 1.);
    v * v * (3. - 2. * v)
}

fn length(a: Point, b: Point) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

// Signed bend selects opposite sides of the line to the wrist, so the two
// mechanisms fold away from one another without flipping their elbows.
fn elbow(base: Point, wrist: Point, upper: f32, lower: f32, bend: f32) -> Point {
    let (dx, dy) = (wrist.0 - base.0, wrist.1 - base.1);
    let d = dx.hypot(dy);
    let along = (upper * upper - lower * lower + d * d) / (2. * d);
    let height = bend * (upper * upper - along * along).max(0.).sqrt();
    (
        base.0 + (along * dx + height * dy) / d,
        base.1 + (along * dy - height * dx) / d,
    )
}

struct Threader {
    tip: Point,
    wrist: Point,
    joint: Point,
    grip: f32,
    detached: bool,
    take_up: f32,
}

impl Threader {
    fn roller(&self, sign: f32) -> Point {
        let span = length(self.tip, SUPPLY.guide);
        let r = sign * (8. + 10. * (1. - self.grip));
        (
            self.tip.0 + r * (SUPPLY.guide.1 - self.tip.1) / span,
            self.tip.1 + r * (self.tip.0 - SUPPLY.guide.0) / span,
        )
    }

    fn at(t: f32) -> Self {
        let reach = ease(t, 1.55, 2.29) - ease(t, 7.58, 8.35);
        let grip = ease(t, 2.29, 2.51) - ease(t, 7.34, 7.58);
        let sweep = ease(t, 2.54, 3.10) - ease(t, 6.62, 7.30);
        let detached = sweep > 0.;
        let guide = SUPPLY.guide;
        // Interpolate angle and free length separately around the guide.
        // The take-up wheel winds in exactly the film lost from the free
        // span, without a speed spike as the arm swings out of the way.
        let full = length(CONTACT, guide);
        let take_up = (full - length(PARK, guide)) * sweep;
        let angle = |p: Point| (p.0 - guide.0).atan2(guide.1 - p.1);
        let theta = angle(CONTACT) + (angle(PARK) - angle(CONTACT)) * sweep;
        let tip = if sweep == 1. {
            PARK
        } else if detached {
            (
                guide.0 + (full - take_up) * theta.sin(),
                guide.1 - (full - take_up) * theta.cos(),
            )
        } else {
            (
                CONTACT.0 + (STOW.0 - CONTACT.0) * (1. - reach),
                CONTACT.1 + (STOW.1 - CONTACT.1) * (1. - reach),
            )
        };
        let wrist = (tip.0 - 13., tip.1 + 45.);
        let joint = elbow(FEED_BASE, wrist, FEED_LINK, FEED_PISTON, -1.);
        Self {
            tip,
            wrist,
            joint,
            grip,
            detached,
            take_up,
        }
    }
}

struct Pose {
    wrist: Point,
    elbow: Point,
    grip: f32,
    carried: bool,
    new: bool,
    distance: f32,
}

impl Pose {
    fn at(t: f32) -> Self {
        let reach =
            ease(t, 1.55, 2.7) - ease(t, LIFT, 4.6) + ease(t, 5., SEATED) - ease(t, 7.05, 8.35);
        let grip = ease(t, 2.68, 3.06) - ease(t, 6.65, 7.);
        let away = 1. - reach;
        let wrist = (HUB.0 - 259. * away * away, HUB.1 - 529. * away);
        let elbow = elbow(BASE, wrist, LINK, PISTON, 1.);
        // Integrate a linear brake and a one-second restart. The take-up
        // reel also compensates for the length held by the threader.
        let brake = (t - 1.55).clamp(0., 0.8);
        let start = (t - RESTART).max(0.);
        let distance = FILM_SPEED
            * (t.min(1.55) + brake - brake * brake / 1.6
                + if start < 1. {
                    start * start / 2.
                } else {
                    start - 0.5
                });
        Self {
            wrist,
            elbow,
            grip,
            carried: (LIFT..SEATED).contains(&t),
            new: t >= 4.8,
            distance,
        }
    }
}

impl Layout {
    /// `plate` is the opacity of the lit plate under the machine. The empty
    /// spindle patch is cut from that plate, so it fades with it.
    pub(super) fn exchange(self, mut stage: Div, t: f32, plate: f32, reels: Reels) -> Div {
        let u = self.0;
        let pose = Pose::at(t);
        let feed = Threader::at(t);
        let stretched = |data: &'static [u8], center: Point, side: f32, angle: f32, (sx, sy): Point, color| {
            let (art, scale) = self.art(data, center, side);
            art.text_color(rgb(color)).with_transformation(
                Transformation::rotate(radians(angle)).with_scaling(size(scale * sx, scale * sy)),
            )
        };
        let part = |data, center, side, angle, color| stretched(data, center, side, angle, (1., 1.), color);
        let disc = |(x, y): Point, r: f32, color| {
            div()
                .absolute()
                .left(px((x - r) * u))
                .top(px((y - r) * u))
                .size(px(2. * r * u))
                .rounded_full()
                .bg(rgb(color))
        };
        let link = |a: Point, b: Point, length: f32| {
            let center = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
            part(
                include_bytes!("linkage.svg"),
                center,
                length * 360. / 310.,
                (b.1 - a.1).atan2(b.0 - a.0),
                0x0b0b0b,
            )
        };
        let cog = |p: Point, r: f32, angle: f32| {
            div()
                .absolute()
                .inset_0()
                .child(disc(p, r * 0.76, 0x101010))
                .child(part(include_bytes!("gear.svg"), p, 2. * r, angle, 0x080808))
                .child(part(
                    include_bytes!("gear.svg"),
                    p,
                    1.46 * r,
                    -angle,
                    0x555555,
                ))
                .child(disc(p, r * 0.23, 0x161616))
                .child(disc(p, r * 0.10, 0xa0a0a0))
        };
        let reel = include_bytes!("reel.svg");
        let distance = reels.base() + f64::from(pose.distance);
        let travel = distance + f64::from(feed.take_up);
        stage = stage
            .child(self.strip(&TAKE_UP, false, pitch(travel)))
            .child(part(
                reel,
                (409., 363.),
                150.,
                turn(travel, TAKE_UP.roll),
                0x0d0d0d,
            ));
        let center = if pose.carried { pose.wrist } else { HUB };
        if feed.detached {
            let (left, top, w, h) = PATCH;
            stage = stage.when(plate > 0., |d| {
                d.child(
                    img(EMPTY.clone())
                        .absolute()
                        .left(px(left as f32 * u))
                        .top(px(top as f32 * u))
                        .w(px(w as f32 * u))
                        .h(px(h as f32 * u))
                        .opacity(plate),
                )
            });
            let (x, y) = feed.tip;
            let (gx, gy) = SUPPLY.guide;
            let span = length(feed.tip, SUPPLY.guide);
            let strip = stretched(
                include_bytes!("leader-strip.svg"),
                ((x + gx) / 2., (y + gy) / 2.),
                224.,
                (x - gx).atan2(gy - y),
                (1., span / 224.),
                0x0b0b0b,
            );
            stage = stage.child(strip);
            // The dots are anchored to the gripped end. Scaling their pitch
            // with the span would make the film appear to stretch like rubber.
            let mut offset = 12.;
            while offset < span - 7. {
                let p = (x + (gx - x) * offset / span, y + (gy - y) * offset / span);
                stage = stage.child(disc(p, 1.95, 0xb0b0b0));
                offset += PITCH;
            }
            stage = stage.child(disc(SUPPLY.guide, 7., 0x0a0a0a)).child(disc(
                SUPPLY.guide,
                3.,
                0x6a6a6a,
            ));
            // The dark coil clears the flange as the empty reel comes forward.
            let radius = if pose.new {
                72.
            } else {
                72. - 42. * ease(t, 3.15, 3.65)
            };
            stage = stage.child(disc(center, radius, 0x121212)).child(stretched(
                include_bytes!("winding.svg"),
                center,
                150.,
                0.,
                (radius / 72., radius / 72.),
                0x333333,
            ));
        } else {
            stage = stage.child(self.strip(&SUPPLY, false, pitch(distance)));
        }
        let twist = if pose.new {
            0.
        } else {
            0.5 * ease(t, 3.15, 4.5)
        };
        stage = stage
            .child(part(
                reel,
                center,
                232.,
                turn(distance, SUPPLY.roll) + twist,
                0x0d0d0d,
            ))
            .child(disc(center, 10., 0x303030))
            .child(disc(center, 5., 0xaaaaaa));
        if !(1.55..=8.35).contains(&t) {
            return stage;
        }
        let (x, y) = pose.wrist;
        let rotation = (pose.elbow.1 - BASE.1).atan2(pose.elbow.0 - BASE.0);
        // The valve vents on pickup and release. A pair of expanding wisps
        // trails the wrist instead of moving with the returning arm.
        for start in [3.04, 6.83] {
            for i in 0..7 {
                let age = t - start - i as f32 * 0.036;
                if (0.0..0.74).contains(&age) {
                    let drift = (i as f32 * 1.8).sin() * 23.;
                    let center = (
                        HUB.0 - 25. - age * (105. + drift),
                        HUB.1 - 20. - age * (78. + drift) - age * age * 105.,
                    );
                    stage = stage.child(
                        disc(center, 4. + age * 29., 0xeeeeee)
                            .opacity(0.23 * (1. - age / 0.74).powi(2)),
                    );
                }
            }
        }
        stage = stage
            .child(link(BASE, pose.elbow, LINK))
            .child(link(pose.elbow, pose.wrist, PISTON))
            .child(cog(pose.elbow, 49., rotation * 3.));
        for sign in [-1., 1.] {
            let hinge = (x + sign * 24., y);
            let angle = if sign > 0. { 0. } else { PI };
            stage = stage
                .child(part(
                    include_bytes!("jaw.svg"),
                    hinge,
                    180.,
                    angle + (1. - pose.grip) * 0.96,
                    0x0b0b0b,
                ))
                .child(disc(hinge, 5., 0x858585));
        }
        let hinge_angle = (feed.joint.1 - FEED_BASE.1).atan2(feed.joint.0 - FEED_BASE.0);
        stage = stage
            .child(cog(pose.wrist, 27., pose.grip * 1.6))
            .child(link(FEED_BASE, feed.joint, FEED_LINK))
            .child(link(feed.joint, feed.wrist, FEED_PISTON))
            .child(cog(feed.joint, 28., hinge_angle * 3.));
        // Two opposing pinch rollers close onto the strip before the reel moves.
        for sign in [-1., 1.] {
            let roller = feed.roller(sign);
            let (dx, dy) = (roller.0 - feed.wrist.0, roller.1 - feed.wrist.1);
            let middle = (
                (roller.0 + feed.wrist.0) * 0.5,
                (roller.1 + feed.wrist.1) * 0.5,
            );
            stage = stage
                .child(stretched(
                    include_bytes!("finger.svg"),
                    middle,
                    64.,
                    dy.atan2(dx),
                    (dx.hypot(dy) / 48., 1.),
                    0x0b0b0b,
                ))
                .child(disc(roller, 8., 0x090909))
                .child(disc(roller, 5., 0x909090))
                .child(disc(roller, 2.5, 0x151515));
        }
        stage.child(cog(feed.wrist, 17., feed.grip * 1.8))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reels_never_jump_into_or_out_of_a_change() {
        let mut reels = Reels::default();
        let idle = |reels: &Reels, clock: f64| clock + reels.offset;
        let clock = 98_765.4;
        let before = idle(&reels, clock);
        // An offer can also begin late in the change, after a seek.
        for t in [0., 4.2] {
            reels.follow(clock, Some(t));
            assert!((reels.base() + f64::from(Pose::at(t).distance) - before).abs() < 0.001);
            reels.follow(clock, None);
            assert!((idle(&reels, clock) - before).abs() < 0.001);
        }
        reels.follow(clock, Some(0.));
        reels.follow(clock + 480., Some(4.));
        let stopped = reels.base() + f64::from(Pose::at(4.).distance);
        reels.follow(clock + 480., None);
        assert!((idle(&reels, clock + 480.) - stopped).abs() < 0.001);
        // Once released, the reels run at full speed again.
        assert!((idle(&reels, clock + 600.) - stopped - 120.).abs() < 0.001);
        for roll in [SUPPLY.roll, TAKE_UP.roll] {
            let (a, b) = (turn(before, roll), turn(before + 1., roll));
            let moved = (b - a + PI).rem_euclid(2. * PI) - PI;
            assert!((moved - 1. / roll).abs() < 0.001);
        }
    }

    #[test]
    fn reel_clock_runs_between_reports_and_follows_pause_and_seek() {
        let start = Instant::now();
        let mut clock = ReelClock::default();
        let mut last = 0.;
        for i in 0..=120 {
            // The film reports 24 positions a second to a 60 Hz display.
            let now = i as f32 / 60.;
            let reported = (now * 24. + 0.001).floor() / 24.;
            let t = clock
                .follow(start + Duration::from_secs_f32(now), Some(reported), true)
                .unwrap();
            assert!((t - now).abs() < 0.05);
            assert!(i == 0 || (0.01..0.02).contains(&(t - last)), "step {}", t - last);
            last = t;
        }
        let later = start + Duration::from_secs(9);
        assert_eq!(clock.follow(later, Some(last), false), Some(last));
        assert_eq!(clock.follow(later, Some(7.), true), Some(7.));
        assert_eq!(clock.follow(later, None, true), None);
        assert_eq!(clock.follow(later, Some(3.), true), Some(3.));
    }

    #[test]
    fn film_is_held_and_tensioned_through_both_handoffs() {
        let mut previous = 0.;
        for frame in 0..=240 {
            let t = frame as f32 / 24.;
            let feed = Threader::at(t);
            let carrier = Pose::at(t);
            assert!((length(FEED_BASE, feed.joint) - FEED_LINK).abs() < 0.01);
            assert!((length(feed.joint, feed.wrist) - FEED_PISTON).abs() < 0.01);
            if carrier.carried {
                assert_eq!(feed.tip, PARK);
                assert!(length(carrier.wrist, feed.tip) > 116. + 18.);
            }
            if feed.detached {
                assert_eq!(feed.grip, 1.);
                for sign in [-1., 1.] {
                    assert!((length(feed.roller(sign), feed.tip) - 8.).abs() < 0.001);
                }
                assert_eq!(carrier.distance, Pose::at(LIFT).distance);
                let free = length(feed.tip, SUPPLY.guide);
                assert!((free + feed.take_up - length(CONTACT, SUPPLY.guide)).abs() < 0.01);
                assert!(feed.take_up > 0.);
            }
            // No discontinuity or apparent reversal from undersampling.
            assert!((feed.take_up - previous).abs() < PITCH / 2.);
            previous = feed.take_up;
        }
        for t in [2.52, 7.32] {
            let feed = Threader::at(t);
            assert_eq!(feed.tip, CONTACT);
            assert_eq!(feed.grip, 1.);
            assert!(!feed.detached);
        }
        for t in [1.55, 8.35] {
            let stowed = Threader::at(t);
            assert!(stowed.joint.0 < -28. && stowed.tip.0 < -30.);
        }
        assert_eq!(Threader::at(RESTART).grip, 0.);
        assert_eq!(Threader::at(RESTART).take_up, 0.);
    }

    #[test]
    fn carrier_hits_both_marks_and_keeps_rigid_links() {
        let mut previous = 0.;
        for i in 0..=240 {
            let p = Pose::at(i as f32 / 24.);
            assert!((length(BASE, p.elbow) - LINK).abs() < 0.01);
            assert!((length(p.elbow, p.wrist) - PISTON).abs() < 0.01);
            if p.carried {
                assert_eq!(p.grip, 1.);
            }
            assert!(p.distance >= previous);
            previous = p.distance;
        }
        for t in [3.15, 6.55] {
            assert_eq!(Pose::at(t).wrist, HUB);
        }
        assert!(Pose::at(4.8).wrist.1 < -116.);
        assert_eq!(Pose::at(3.).distance, Pose::at(7.).distance);
        assert!(Pose::at(9.).distance > Pose::at(8.).distance);
    }
}
