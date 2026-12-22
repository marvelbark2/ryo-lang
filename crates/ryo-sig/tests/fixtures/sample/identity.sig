prelude identity
type Badge
    kind handle
    native std_badge

fn Badge.stamp(s: secret) -> Badge
    effects none
    errors none
    native std_badge_stamp

fn check(b: Badge, s: secret) -> bool
    effects none
    errors none
    native std_badge_check

type Roster<U>
    kind handle
    native std_roster

fn present<U>(roster: Roster<U>) -> U?
    effects db.read
    errors none
    native std_roster_present

fn enrol<U>(roster: Roster<U>, member: U) -> void
    effects db.write
    errors none
    prelude

type Moment = { week: int, tick: int, mark: Badge? }

fn every_effect() -> void
    effects db.read, db.write, emit, publish, net.read, net.idem, net.write, state.read, state.write, time, fs.read, fs.write, sh, env
    errors none
    native std_sample_every_effect
