//! MathML layout benchmarks: a long formula and deep nesting.
//! `cargo bench -p inza-math`.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};

/// A sum of `terms` terms with scripts and fractions.
fn long_math(terms: usize) -> String {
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

/// `depth` nested fractions.
fn nested_fractions(depth: usize) -> String {
    let mut m = String::from("<mn>1</mn>");
    for _ in 0..depth {
        m = format!("<mfrac><mn>1</mn><mrow><mn>1</mn><mo>+</mo>{m}</mrow></mfrac>");
    }
    format!("<math>{m}</math>")
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("math");
    let long = long_math(600);
    g.bench_function("layout_600_terms", |b| {
        b.iter(|| black_box(inza_math::layout(&long, 17.0).unwrap()))
    });
    let deep = nested_fractions(30);
    g.bench_function("layout_30_nested_fractions", |b| {
        b.iter(|| black_box(inza_math::layout(&deep, 17.0).unwrap()))
    });
    let small = long_math(3);
    g.bench_function("layout_3_terms", |b| {
        b.iter(|| black_box(inza_math::layout(&small, 17.0).unwrap()))
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
