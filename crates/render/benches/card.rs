//! Card tree benchmarks of content that used to be slow: deep nesting and
//! long math. `cargo bench -p inza-render`.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use inza_render::{Note, RenderOptions, Side, render_card};

fn note(prompt: &str, answer: &str) -> Note {
    serde_json::from_value(serde_json::json!({
        "body": {"type": "prompt_response", "prompt": prompt, "answer": answer}
    }))
    .unwrap()
}

/// `depth` nested blockquotes around a short text.
pub fn nested_blockquotes(depth: usize) -> String {
    "<blockquote>".repeat(depth) + "deep text" + &"</blockquote>".repeat(depth)
}

/// A `<math>` sum of `terms` terms with scripts and fractions.
pub fn long_math(terms: usize) -> String {
    let mut m = String::from("<math display=\"block\"><mrow>");
    for i in 0..terms {
        if i > 0 {
            m.push_str("<mo>+</mo>");
        }
        m.push_str(&format!(
            "<msup><mi>x</mi><mn>{i}</mn></msup><mfrac><mn>1</mn><mn>{}</mn></mfrac>",
            i + 1
        ));
    }
    m + "</mrow></math>"
}

fn bench(c: &mut Criterion) {
    let opts = RenderOptions::default();
    let mut g = c.benchmark_group("render");
    let deep = note(&nested_blockquotes(60), "answer");
    g.bench_function("blockquotes_60", |b| {
        b.iter(|| black_box(render_card(&deep, "", Side::Back, &opts).unwrap()))
    });
    let math = note("Sum", &long_math(600));
    g.bench_function("math_600_terms", |b| {
        b.iter(|| black_box(render_card(&math, "", Side::Back, &opts).unwrap()))
    });
    let plain = note(
        "What is <b>ownership</b>?",
        "<p>Each value has <mark>one owner</mark>.</p><ul><li>a</li><li>b</li></ul>",
    );
    g.bench_function("simple", |b| {
        b.iter(|| black_box(render_card(&plain, "", Side::Back, &opts).unwrap()))
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
