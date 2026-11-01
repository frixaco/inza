//! Field value encoding: CBOR through serde, the compact schedule state of
//! review events, and the memory state of the replay hook.

use ciborium::value::Value;
use inza_sched::{Due, MemoryState, Phase, Schedule};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// CBOR `null`: an absent field value.
pub const NULL: [u8; 1] = [0xf6];

pub fn enc<T: Serialize + ?Sized>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).expect("CBOR encoding into memory");
    out
}

pub fn dec<T: DeserializeOwned>(b: &[u8]) -> Result<T> {
    ciborium::from_reader(b).map_err(|e| Error::Decode(format!("field value: {e}")))
}

pub fn is_null(b: &[u8]) -> bool {
    b == NULL
}

/// Decodes an optional value: missing or `null` is `None`.
pub fn dec_opt<T: DeserializeOwned>(b: Option<&[u8]>) -> Result<Option<T>> {
    match b {
        None => Ok(None),
        Some(b) if is_null(b) => Ok(None),
        Some(b) => dec(b).map(Some),
    }
}

pub fn enc_opt<T: Serialize>(v: Option<&T>) -> Vec<u8> {
    match v {
        Some(v) => enc(v),
        None => NULL.to_vec(),
    }
}

fn val_bytes(v: &Value) -> Vec<u8> {
    enc(v)
}

fn int(v: i64) -> Value {
    Value::Integer(v.into())
}

fn opt_f(v: Option<f32>) -> Value {
    v.map_or(Value::Null, |f| Value::Float(f as f64))
}

fn as_i64(v: &Value) -> Result<i64> {
    v.as_integer()
        .and_then(|i| i64::try_from(i).ok())
        .ok_or_else(|| Error::Decode("schedule: expected integer".into()))
}

fn as_opt_f(v: &Value) -> Result<Option<f32>> {
    match v {
        Value::Null => Ok(None),
        Value::Float(f) => Ok(Some(*f as f32)),
        Value::Integer(i) => Ok(Some(i64::try_from(*i).unwrap_or(0) as f32)),
        _ => Err(Error::Decode("schedule: expected float".into())),
    }
}

/// The compact schedule state of a `review` or `schedule_set` event: a CBOR
/// array `[phase, due kind, due value, interval days, step secs, remaining
/// steps, reps, lapses, stability, difficulty, last review day]`. About
/// 30 bytes.
pub fn encode_schedule(s: &Schedule) -> Vec<u8> {
    let phase = match s.phase {
        Phase::New => 0,
        Phase::Learning => 1,
        Phase::Review => 2,
        Phase::Relearning => 3,
    };
    let (dk, dv) = match s.due {
        Due::New { position } => (0, position as i64),
        Due::At { ms } => (1, ms),
        Due::Day { day } => (2, day as i64),
    };
    let v = Value::Array(vec![
        int(phase),
        int(dk),
        int(dv),
        int(s.interval_days as i64),
        int(s.step_secs as i64),
        int(s.remaining_steps as i64),
        int(s.reps as i64),
        int(s.lapses as i64),
        opt_f(s.memory.map(|m| m.stability)),
        opt_f(s.memory.map(|m| m.difficulty)),
        s.last_review_day.map_or(Value::Null, |d| int(d as i64)),
    ]);
    val_bytes(&v)
}

pub fn decode_schedule(b: &[u8]) -> Result<Schedule> {
    // The study index decodes the schedule of every reviewed card on a
    // cold open; through `Value` that was a tenth of the load.
    match fast_schedule(b) {
        Some(s) => Ok(s),
        None => decode_schedule_value(b),
    }
}

/// One CBOR item of a schedule array.
#[derive(Clone, Copy)]
enum Item {
    Int(i64),
    Float(f64),
    Null,
}

/// Reads the next item; `None` for anything else than an integer that
/// fits `i64`, a float, or `null`.
fn next_item(b: &mut &[u8]) -> Option<Item> {
    let (&head, rest) = b.split_first()?;
    let (major, info) = (head >> 5, head & 0x1f);
    let len = match info {
        0..=23 => 0,
        24 => 1,
        25 => 2,
        26 => 4,
        27 => 8,
        _ => return None,
    };
    if rest.len() < len {
        return None;
    }
    let (arg, rest) = rest.split_at(len);
    let n = arg.iter().fold(0u64, |n, x| n << 8 | u64::from(*x));
    let n = if len == 0 { u64::from(info) } else { n };
    *b = rest;
    match (major, info) {
        (0, _) => i64::try_from(n).ok().map(Item::Int),
        (1, _) => i64::try_from(n).ok().map(|n| Item::Int(-1 - n)),
        (7, 22) => Some(Item::Null),
        (7, 25) => Some(Item::Float(f16_to_f64(n as u16))),
        (7, 26) => Some(Item::Float(f64::from(f32::from_bits(n as u32)))),
        (7, 27) => Some(Item::Float(f64::from_bits(n))),
        _ => None,
    }
}

fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let mant = f64::from(h & 0x3ff);
    sign * match exp {
        0 => mant * 2f64.powi(-24),
        31 if mant == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mant / 1024.0) * 2f64.powi(exp - 15),
    }
}

/// [`decode_schedule`] for the bytes [`encode_schedule`] writes; `None`
/// for anything else, which the `Value` decoder then reads (or rejects)
/// as before.
fn fast_schedule(mut b: &[u8]) -> Option<Schedule> {
    let (&0x8b, rest) = b.split_first()? else {
        return None;
    };
    b = rest;
    let mut a = [Item::Null; 11];
    for x in &mut a {
        *x = next_item(&mut b)?;
    }
    if !b.is_empty() {
        return None;
    }
    let int = |i: usize| match a[i] {
        Item::Int(n) => Some(n),
        _ => None,
    };
    let u = |i: usize| u32::try_from(int(i)?).ok();
    let f = |i: usize| match a[i] {
        Item::Null => Some(None),
        Item::Float(x) => Some(Some(x as f32)),
        Item::Int(n) => Some(Some(n as f32)),
    };
    let phase = match int(0)? {
        0 => Phase::New,
        1 => Phase::Learning,
        2 => Phase::Review,
        3 => Phase::Relearning,
        _ => return None,
    };
    let dv = int(2)?;
    let due = match int(1)? {
        0 => Due::New {
            position: u32::try_from(dv).unwrap_or(0),
        },
        1 => Due::At { ms: dv },
        2 => Due::Day {
            day: i32::try_from(dv).unwrap_or(0),
        },
        _ => return None,
    };
    let memory = match (f(8)?, f(9)?) {
        (Some(stability), Some(difficulty)) => Some(MemoryState {
            stability,
            difficulty,
        }),
        _ => None,
    };
    let last_review_day = match a[10] {
        Item::Null => None,
        _ => Some(i32::try_from(int(10)?).ok()?),
    };
    Some(Schedule {
        phase,
        due,
        interval_days: u(3)?,
        step_secs: u(4)?,
        remaining_steps: u(5)?,
        reps: u(6)?,
        lapses: u(7)?,
        memory,
        last_review_day,
    })
}

fn decode_schedule_value(b: &[u8]) -> Result<Schedule> {
    let v: Value = dec(b)?;
    let Value::Array(a) = v else {
        return Err(Error::Decode("schedule: expected array".into()));
    };
    if a.len() != 11 {
        return Err(Error::Decode("schedule: expected 11 items".into()));
    }
    let u = |i: usize| -> Result<u32> {
        u32::try_from(as_i64(&a[i])?).map_err(|_| Error::Decode("schedule: range".into()))
    };
    let phase = match as_i64(&a[0])? {
        0 => Phase::New,
        1 => Phase::Learning,
        2 => Phase::Review,
        3 => Phase::Relearning,
        _ => return Err(Error::Decode("schedule: phase".into())),
    };
    let dv = as_i64(&a[2])?;
    let due = match as_i64(&a[1])? {
        0 => Due::New {
            position: u32::try_from(dv).unwrap_or(0),
        },
        1 => Due::At { ms: dv },
        2 => Due::Day {
            day: i32::try_from(dv).unwrap_or(0),
        },
        _ => return Err(Error::Decode("schedule: due kind".into())),
    };
    let memory = match (as_opt_f(&a[8])?, as_opt_f(&a[9])?) {
        (Some(stability), Some(difficulty)) => Some(MemoryState {
            stability,
            difficulty,
        }),
        _ => None,
    };
    let last_review_day = match &a[10] {
        Value::Null => None,
        v => Some(i32::try_from(as_i64(v)?).map_err(|_| Error::Decode("schedule: day".into()))?),
    };
    Ok(Schedule {
        phase,
        due,
        interval_days: u(3)?,
        step_secs: u(4)?,
        remaining_steps: u(5)?,
        reps: u(6)?,
        lapses: u(7)?,
        memory,
        last_review_day,
    })
}

/// Memory state bytes of the replay hook: `[stability, difficulty]`.
pub fn encode_memory(m: &MemoryState) -> Vec<u8> {
    val_bytes(&Value::Array(vec![
        Value::Float(m.stability as f64),
        Value::Float(m.difficulty as f64),
    ]))
}

pub fn decode_memory(b: &[u8]) -> Option<MemoryState> {
    let v: Value = dec(b).ok()?;
    let Value::Array(a) = v else { return None };
    match (a.first()?, a.get(1)?) {
        (Value::Float(s), Value::Float(d)) => Some(MemoryState {
            stability: *s as f32,
            difficulty: *d as f32,
        }),
        _ => None,
    }
}

pub fn hex(b: &[u8]) -> String {
    inza_sync::types::hex(b)
}

pub fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fast decoder reads what the `Value` decoder reads: schedules
    /// with every phase and due kind, values at the edges of their types,
    /// floats in half, single, and double precision, and integers in the
    /// float places.
    #[test]
    fn fast_schedule_decodes_like_value() {
        let mut cases = Vec::new();
        let floats = [
            None,
            Some(0.0f32),
            Some(1.5),
            Some(-2.0),
            Some(12.345),
            Some(1e-7),
            Some(6.1e-5),
            Some(3.0e38),
            Some(f32::INFINITY),
        ];
        for (i, phase) in [
            Phase::New,
            Phase::Learning,
            Phase::Review,
            Phase::Relearning,
        ]
        .into_iter()
        .enumerate()
        {
            for due in [
                Due::New { position: 0 },
                Due::New { position: u32::MAX },
                Due::At { ms: i64::MIN },
                Due::At {
                    ms: 1_767_268_800_123,
                },
                Due::Day { day: -5 },
                Due::Day { day: i32::MAX },
            ] {
                for (j, st) in floats.iter().enumerate() {
                    let n = (i * 7 + j) as u32;
                    cases.push(Schedule {
                        phase,
                        due,
                        interval_days: [0, 23, 24, 255, 256, 65_536, u32::MAX][j % 7],
                        step_secs: n * 600,
                        remaining_steps: n % 3,
                        reps: n,
                        lapses: u32::MAX - n,
                        memory: st.map(|s| MemoryState {
                            stability: s,
                            difficulty: floats[(j + 3) % floats.len()].unwrap_or(5.0),
                        }),
                        last_review_day: [None, Some(-1), Some(20_400), Some(i32::MIN)][j % 4],
                    });
                }
            }
        }
        for s in &cases {
            let b = encode_schedule(s);
            assert_eq!(fast_schedule(&b), Some(s.clone()), "{b:02x?}");
            assert_eq!(decode_schedule_value(&b).unwrap(), *s);
        }
        // Not what `encode_schedule` writes: both decoders agree.
        let int = |v: i64| Value::Integer(v.into());
        let arr = |items: Vec<Value>| enc(&Value::Array(items));
        let base = || -> Vec<Value> {
            vec![
                int(2),
                int(2),
                int(5),
                int(1),
                int(0),
                int(0),
                int(1),
                int(0),
                Value::Null,
                Value::Null,
                Value::Null,
            ]
        };
        let mut odd = Vec::new();
        let mut v = base();
        v[8] = int(3);
        v[9] = int(-4);
        odd.push(arr(v));
        let mut v = base();
        v[3] = int(-1);
        odd.push(arr(v));
        let mut v = base();
        v[0] = int(9);
        odd.push(arr(v));
        let mut v = base();
        v[2] = int(i64::from(u32::MAX) + 1);
        odd.push(arr(v));
        let mut v = base();
        v[4] = Value::Float(1.0);
        odd.push(arr(v));
        let mut v = base();
        v[8] = Value::Bool(true);
        odd.push(arr(v));
        odd.push(arr(base()[..10].to_vec()));
        let mut long = arr(base());
        long.push(0);
        odd.push(long);
        odd.push(vec![0x8b]);
        odd.push(Vec::new());
        for b in &odd {
            let slow = decode_schedule_value(b).ok();
            assert_eq!(decode_schedule(b).ok(), slow, "{b:02x?}");
            if fast_schedule(b).is_some() {
                assert_eq!(fast_schedule(b), slow, "{b:02x?}");
            }
        }
    }

    #[test]
    fn schedule_round_trip_is_small() {
        let mut s = Schedule::new(7);
        assert_eq!(decode_schedule(&encode_schedule(&s)).unwrap(), s);
        s.phase = Phase::Review;
        s.due = Due::Day { day: 20_400 };
        s.interval_days = 12;
        s.reps = 4;
        s.memory = Some(MemoryState {
            stability: 12.345,
            difficulty: 5.5,
        });
        s.last_review_day = Some(20_388);
        let b = encode_schedule(&s);
        assert!(b.len() < 40, "{}", b.len());
        assert_eq!(decode_schedule(&b).unwrap(), s);
    }
}
