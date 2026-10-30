//! `inza settings`: account settings and a deck's study settings, as flat
//! keys (`order.new_gather` for the queue order); and `inza optimize`,
//! which trains the FSRS parameters of a deck's preset.

use inza_core::{PresetView, UserSettingsView};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::Ctx;
use crate::cli::SettingsCmd;
use crate::error::{Error, Result};
use crate::output::Ansi;
use crate::text::{count, one_line};

/// Where each key lives in the view's JSON (a JSON pointer), or `None` for
/// an unknown key.
type Locate = fn(&str) -> Option<String>;

fn account_key(k: &str) -> Option<String> {
    match k {
        "typed_answers" => Some("/typed_answers".into()),
        k if !k.contains(['/', '.']) => Some(format!("/settings/{k}")),
        _ => None,
    }
}

fn preset_key(k: &str) -> Option<String> {
    match k {
        "name" | "autoplay" => Some(format!("/{k}")),
        // The ID names the preset; the parameters come from `inza optimize`.
        "id" | "fsrs_parameters" => None,
        k => match k.strip_prefix("order.") {
            Some(o) if !o.contains(['/', '.']) => Some(format!("/preset/order/{o}")),
            Some(_) => None,
            None if !k.contains(['/', '.']) && k != "order" => Some(format!("/preset/{k}")),
            None => None,
        },
    }
}

/// The settings as `(key, value)` rows, in the order of the view.
fn rows(v: &Value, account: bool) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let obj = |p: &str| {
        v.pointer(p)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    if account {
        for (k, x) in obj("/settings") {
            out.push((k, x));
        }
        out.push(("typed_answers".into(), v["typed_answers"].clone()));
    } else {
        out.push(("name".into(), v["name"].clone()));
        for (k, x) in obj("/preset") {
            if k != "order" {
                out.push((k, x));
            }
        }
        for (k, x) in obj("/preset/order") {
            out.push((format!("order.{k}"), x));
        }
        out.push(("autoplay".into(), v["autoplay"].clone()));
    }
    out
}

/// Sets `KEY=VALUE` pairs in a view and reads it back, so serde checks
/// every type.
fn apply<T: Serialize + DeserializeOwned>(
    view: &T,
    values: &[String],
    locate: Locate,
    hint: &str,
) -> Result<T> {
    let mut v = serde_json::to_value(view).expect("settings serialize");
    for kv in values {
        let (k, val) = kv
            .split_once('=')
            .ok_or_else(|| Error::usage(format!("{kv}: use KEY=VALUE")))?;
        let unknown = || Error::usage(format!("unknown setting `{k}`; `{hint}` lists them"));
        let slot = locate(k)
            .and_then(|p| v.pointer_mut(&p))
            .ok_or_else(unknown)?;
        *slot = serde_json::from_str(val).unwrap_or_else(|_| Value::String(val.to_string()));
    }
    serde_json::from_value(v).map_err(|e| Error::usage(format!("{}: {e}", values.join(" "))))
}

/// A number as written by a person: `0.9`, not `0.8999999761581421`.
fn show(v: &Value) -> String {
    match v {
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or(0.0);
            let s = format!("{f:.4}");
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }
        Value::Array(a) => format!("[{}]", a.iter().map(show).collect::<Vec<_>>().join(", ")),
        Value::String(s) => one_line(s),
        Value::Null => "(none)".into(),
        other => other.to_string(),
    }
}

fn settings_text(title: &str, v: &Value, account: bool, a: Ansi) -> String {
    let rows = rows(v, account);
    let w = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let mut t = vec![a.bold(title)];
    for (k, x) in rows {
        if k == "fsrs_parameters" && x.as_array().is_some_and(Vec::is_empty) {
            t.push(format!(
                "  {k:<w$}  (defaults; `inza optimize` trains them)"
            ));
        } else {
            t.push(format!("  {k:<w$}  {}", show(&x)));
        }
    }
    t.join("\n")
}

pub fn run(cx: &mut Ctx, c: Option<SettingsCmd>) -> Result {
    let mut s = cx.store()?;
    match c.unwrap_or(SettingsCmd::Show { deck: None }) {
        SettingsCmd::Show { deck: None } => {
            let u = s.user_settings()?;
            let v = serde_json::to_value(&u).expect("settings serialize");
            cx.out
                .emit(&u, |a| settings_text("Account settings", &v, true, a));
        }
        SettingsCmd::Show { deck: Some(d) } => {
            let p = s.deck_preset(&d)?;
            let v = serde_json::to_value(&p).expect("settings serialize");
            cx.out.emit(&p, |a| {
                settings_text(
                    &format!("Study settings of {d} (preset {})", p.id),
                    &v,
                    false,
                    a,
                )
            });
        }
        SettingsCmd::Set { deck: None, values } => {
            let u: UserSettingsView =
                apply(&s.user_settings()?, &values, account_key, "inza settings")?;
            s.set_user_settings(&u)?;
            let v = serde_json::to_value(&u).expect("settings serialize");
            cx.out.emit(&u, |a| {
                settings_text("Saved. Run `inza sync` to send it.", &v, true, a)
            });
        }
        SettingsCmd::Set {
            deck: Some(d),
            values,
        } => {
            let hint = format!("inza settings show --deck {d}");
            let p: PresetView = apply(&s.deck_preset(&d)?, &values, preset_key, &hint)?;
            s.set_preset(&p)?;
            let shared: Vec<String> = s
                .decks()?
                .into_iter()
                .filter(|x| x.preset == p.id && x.id != d)
                .map(|x| x.id)
                .collect();
            let v = serde_json::to_value(&p).expect("settings serialize");
            cx.out.emit(&p, |a| {
                let mut title = format!("Saved preset {}. Run `inza sync` to send it.", p.id);
                if !shared.is_empty() {
                    title.push_str(&format!(
                        "\nThe preset also applies to {}; `inza deck edit {d} --preset NAME` gives {d} its own.",
                        shared.join(", ")
                    ));
                }
                settings_text(&title, &v, false, a)
            });
        }
    }
    Ok(())
}

pub fn optimize(cx: &mut Ctx, deck: &str) -> Result {
    let mut s = cx.store()?;
    let preset = s.deck(deck)?.preset;
    let r = s.optimize(&preset)?;
    cx.out.emit(&json!({ "preset": preset, "result": r }), |_| {
        if r.improved {
            format!(
                "Trained on {}: log loss {:.4} → {:.4}. Preset {preset} has the new parameters; `inza sync` sends them.",
                count(r.review_count as usize, "review"),
                r.log_loss_before,
                r.log_loss_after
            )
        } else {
            format!(
                "Trained on {}: no improvement (log loss {:.4}). The parameters stay.",
                count(r.review_count as usize, "review"),
                r.log_loss_before
            )
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_changes_values_and_clears_optional_ones() {
        let store = inza_core::Store::open_in_memory(Box::new(
            inza_core::sync::device::SystemEnv::default(),
        ))
        .unwrap();
        let p = store.preset("default").unwrap();
        let q = apply(
            &p,
            &[
                "new_per_day=10".into(),
                "order.new_gather=random_cards".into(),
            ],
            preset_key,
            "h",
        )
        .unwrap();
        assert_eq!(q.preset.new_per_day, 10);
        assert_eq!(q.id, "default");
        let u = store.user_settings().unwrap();
        let v = apply(
            &u,
            &["reviews_per_day=100".into(), "typed_answers=false".into()],
            account_key,
            "h",
        )
        .unwrap();
        assert_eq!(v.settings.reviews_per_day, Some(100));
        assert!(!v.typed_answers);
        let v = apply(&v, &["reviews_per_day=null".into()], account_key, "h").unwrap();
        assert_eq!(v.settings.reviews_per_day, None);
    }

    #[test]
    fn floats_print_as_written() {
        assert_eq!(show(&serde_json::json!(0.8999999761581421)), "0.9");
        assert_eq!(show(&serde_json::json!([1.0, 10.0])), "[1, 10]");
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Any KEY=VALUE is a valid preset or a usage error, and the
        /// preset keeps its ID and FSRS parameters.
        #[test]
        fn set_keeps_the_preset_id_and_parameters(
            kvs in proptest::collection::vec(
                (prop_oneof![
                    Just("id".to_string()),
                    Just("fsrs_parameters".to_string()),
                    Just("order".to_string()),
                    Just("order.new_gather".to_string()),
                    Just("new_per_day".to_string()),
                    Just("/preset/id".to_string()),
                    "[a-z_./]{0,12}",
                ], ".{0,12}"),
                1..4,
            )
        ) {
            let store = inza_core::Store::open_in_memory(Box::new(
                inza_core::sync::device::SystemEnv::default(),
            ))
            .unwrap();
            let p = store.preset("default").unwrap();
            let values: Vec<String> = kvs.iter().map(|(k, v)| format!("{k}={v}")).collect();
            match apply(&p, &values, preset_key, "h") {
                Ok(q) => {
                    prop_assert_eq!(&q.id, &p.id);
                    prop_assert_eq!(&q.preset.fsrs_parameters, &p.preset.fsrs_parameters);
                }
                Err(e) => prop_assert_eq!(e.kind, "usage"),
            }
        }
    }
}
