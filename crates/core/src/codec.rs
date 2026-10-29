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
/// steps, reps, lapses, stability, difficulty, last review day, new
/// position]`. About 30 bytes.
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
        int(s.new_position as i64),
    ]);
    val_bytes(&v)
}

pub fn decode_schedule(b: &[u8]) -> Result<Schedule> {
    let v: Value = dec(b)?;
    let Value::Array(a) = v else {
        return Err(Error::Decode("schedule: expected array".into()));
    };
    if a.len() != 12 {
        return Err(Error::Decode("schedule: expected 12 items".into()));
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
        new_position: u(11)?,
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
        assert_eq!(unhex(&hex(&[7u8; 32])), Some([7u8; 32]));
    }
}
