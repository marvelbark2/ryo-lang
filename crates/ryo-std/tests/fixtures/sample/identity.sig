prelude identity
type Password
    native std_password

fn Password.hash(s: secret) -> Password
    effects none
    errors none
    native std_password_hash

fn verify(p: Password, s: secret) -> bool
    effects none
    errors none
    native std_password_verify

type Sessions<U>
    native std_sessions

fn current<U>(sessions: Sessions<U>) -> U?
    effects db.read
    errors none
    native std_sessions_current

fn login<U>(sessions: Sessions<U>, user: U) -> void
    effects db.write
    errors none
    prelude

type Civil = { year: int, month: int, day: int, hour: int, minute: int, second: int, micro: int, weekday: Weekday, offset: duration }
    prelude

fn every_effect() -> void
    effects db.read, db.write, emit, publish, net.read, net.idem, net.write, state.read, state.write, time, fs.read, fs.write, sh, env
    errors none
    native std_sample_every_effect
