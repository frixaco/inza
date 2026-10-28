//! Writes the sample formulas in `gallery/` as SVG files.
//!
//! ```sh
//! cargo run -p inza-math --example gallery
//! # optional PNGs:
//! for f in crates/math/gallery/*.svg; do rsvg-convert -z 2 "$f" -o "${f%.svg}.png"; done
//! ```

const SAMPLES: &[(&str, &str)] = &[
    (
        "quadratic-formula",
        r#"<math display="block"><mi>x</mi><mo>=</mo><mfrac><mrow><mo>-</mo><mi>b</mi><mo>±</mo><msqrt><msup><mi>b</mi><mn>2</mn></msup><mo>-</mo><mn>4</mn><mi>a</mi><mi>c</mi></msqrt></mrow><mrow><mn>2</mn><mi>a</mi></mrow></mfrac></math>"#,
    ),
    (
        "quadratic-inline",
        r#"<math><mi>x</mi><mo>=</mo><mfrac><mrow><mo>-</mo><mi>b</mi><mo>±</mo><msqrt><msup><mi>b</mi><mn>2</mn></msup><mo>-</mo><mn>4</mn><mi>a</mi><mi>c</mi></msqrt></mrow><mrow><mn>2</mn><mi>a</mi></mrow></mfrac></math>"#,
    ),
    (
        "integral-limits",
        r#"<math display="block"><msubsup><mo>∫</mo><mn>0</mn><mi>∞</mi></msubsup><msup><mi>e</mi><mrow><mo>-</mo><msup><mi>x</mi><mn>2</mn></msup></mrow></msup><mi>d</mi><mi>x</mi><mo>=</mo><mfrac><msqrt><mi>π</mi></msqrt><mn>2</mn></mfrac></math>"#,
    ),
    (
        "integral-inline",
        r#"<math><msubsup><mo>∫</mo><mi>a</mi><mi>b</mi></msubsup><mi>f</mi><mo>(</mo><mi>x</mi><mo>)</mo><mi>d</mi><mi>x</mi><mo>=</mo><mi>F</mi><mo>(</mo><mi>b</mi><mo>)</mo><mo>-</mo><mi>F</mi><mo>(</mo><mi>a</mi><mo>)</mo></math>"#,
    ),
    (
        "integral-underover",
        r#"<math display="block"><munderover><mo>∫</mo><mn>0</mn><mn>1</mn></munderover><msup><mi>x</mi><mi>n</mi></msup><mi>d</mi><mi>x</mi></math>"#,
    ),
    (
        "sum-display",
        r#"<math display="block"><munderover><mo>∑</mo><mrow><mi>k</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover><mi>k</mi><mo>=</mo><mfrac><mrow><mi>n</mi><mo>(</mo><mi>n</mi><mo>+</mo><mn>1</mn><mo>)</mo></mrow><mn>2</mn></mfrac></math>"#,
    ),
    (
        "sum-inline",
        r#"<math><munderover><mo>∑</mo><mrow><mi>k</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover><mi>k</mi><mo>=</mo><mfrac><mrow><mi>n</mi><mo>(</mo><mi>n</mi><mo>+</mo><mn>1</mn><mo>)</mo></mrow><mn>2</mn></mfrac></math>"#,
    ),
    (
        "product",
        r#"<math display="block"><munderover><mo>∏</mo><mrow><mi>p</mi><mtext>&nbsp;prime</mtext></mrow><mi></mi></munderover><mfrac><mn>1</mn><mrow><mn>1</mn><mo>-</mo><msup><mi>p</mi><mrow><mo>-</mo><mi>s</mi></mrow></msup></mrow></mfrac><mo>=</mo><munderover><mo>∑</mo><mrow><mi>n</mi><mo>=</mo><mn>1</mn></mrow><mi>∞</mi></munderover><mfrac><mn>1</mn><msup><mi>n</mi><mi>s</mi></msup></mfrac></math>"#,
    ),
    (
        "limit",
        r#"<math display="block"><munder><mo>lim</mo><mrow><mi>x</mi><mo>→</mo><mn>0</mn></mrow></munder><mfrac><mrow><mi>sin</mi><mi>x</mi></mrow><mi>x</mi></mfrac><mo>=</mo><mn>1</mn></math>"#,
    ),
    (
        "limit-mi",
        r#"<math display="block"><munder><mi>lim</mi><mrow><mi>n</mi><mo>→</mo><mi>∞</mi></mrow></munder><msup><mrow><mo>(</mo><mn>1</mn><mo>+</mo><mfrac><mn>1</mn><mi>n</mi></mfrac><mo>)</mo></mrow><mi>n</mi></msup><mo>=</mo><mi>e</mi></math>"#,
    ),
    (
        "matrix-2x2",
        r#"<math display="block"><mi>A</mi><mo>=</mo><mrow><mo>(</mo><mtable><mtr><mtd><mi>a</mi></mtd><mtd><mi>b</mi></mtd></mtr><mtr><mtd><mi>c</mi></mtd><mtd><mi>d</mi></mtd></mtr></mtable><mo>)</mo></mrow></math>"#,
    ),
    (
        "matrix-3x3",
        r#"<math display="block"><mrow><mo>[</mo><mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>0</mn></mtd><mtd><mn>0</mn></mtd></mtr><mtr><mtd><mn>0</mn></mtd><mtd><mrow><mi>cos</mi><mi>θ</mi></mrow></mtd><mtd><mrow><mo>-</mo><mi>sin</mi><mi>θ</mi></mrow></mtd></mtr><mtr><mtd><mn>0</mn></mtd><mtd><mrow><mi>sin</mi><mi>θ</mi></mrow></mtd><mtd><mrow><mi>cos</mi><mi>θ</mi></mrow></mtd></mtr></mtable><mo>]</mo></mrow></math>"#,
    ),
    (
        "determinant",
        r#"<math display="block"><mrow><mo>|</mo><mtable><mtr><mtd><msub><mi>a</mi><mn>11</mn></msub></mtd><mtd><msub><mi>a</mi><mn>12</mn></msub></mtd></mtr><mtr><mtd><msub><mi>a</mi><mn>21</mn></msub></mtd><mtd><msub><mi>a</mi><mn>22</mn></msub></mtd></mtr></mtable><mo>|</mo></mrow><mo>=</mo><msub><mi>a</mi><mn>11</mn></msub><msub><mi>a</mi><mn>22</mn></msub><mo>-</mo><msub><mi>a</mi><mn>12</mn></msub><msub><mi>a</mi><mn>21</mn></msub></math>"#,
    ),
    (
        "cases",
        r#"<math display="block"><mrow><mo>|</mo><mi>x</mi><mo>|</mo></mrow><mo>=</mo><mrow><mo>{</mo><mtable><mtr><mtd><mi>x</mi></mtd><mtd><mtext>if&nbsp;</mtext><mi>x</mi><mo>≥</mo><mn>0</mn></mtd></mtr><mtr><mtd><mo>-</mo><mi>x</mi></mtd><mtd><mtext>otherwise</mtext></mtd></mtr></mtable></mrow></math>"#,
    ),
    (
        "nested-fractions",
        r#"<math display="block"><mfrac><mn>1</mn><mrow><mn>1</mn><mo>+</mo><mfrac><mn>1</mn><mrow><mn>1</mn><mo>+</mo><mfrac><mn>1</mn><mrow><mn>1</mn><mo>+</mo><mi>x</mi></mrow></mfrac></mrow></mfrac></mrow></mfrac></math>"#,
    ),
    (
        "continued-fraction",
        r#"<math display="block"><msqrt><mn>2</mn></msqrt><mo>=</mo><mn>1</mn><mo>+</mo><mfrac><mn>1</mn><mrow><mn>2</mn><mo>+</mo><mfrac><mn>1</mn><mrow><mn>2</mn><mo>+</mo><mo>⋯</mo></mrow></mfrac></mrow></mfrac></math>"#,
    ),
    (
        "cube-root",
        r#"<math display="block"><mroot><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mn>3</mn></mroot><mo>+</mo><mroot><mfrac><mi>a</mi><mi>b</mi></mfrac><mi>n</mi></mroot></math>"#,
    ),
    (
        "nested-roots",
        r#"<math display="block"><msqrt><mn>1</mn><mo>+</mo><msqrt><mn>1</mn><mo>+</mo><msqrt><mn>1</mn><mo>+</mo><msqrt><mn>1</mn><mo>+</mo><mi>x</mi></msqrt></msqrt></msqrt></msqrt></math>"#,
    ),
    (
        "tall-root",
        r#"<math display="block"><msqrt><mfrac><mrow><msup><mi>a</mi><mn>2</mn></msup><mo>+</mo><msup><mi>b</mi><mn>2</mn></msup></mrow><mrow><mfrac><mn>1</mn><mn>2</mn></mfrac><mo>+</mo><mfrac><mn>3</mn><mn>4</mn></mfrac></mrow></mfrac></msqrt></math>"#,
    ),
    (
        "chemistry-water",
        r#"<math><msub><mi mathvariant="normal">H</mi><mn>2</mn></msub><mi mathvariant="normal">O</mi></math>"#,
    ),
    (
        "chemistry-reaction",
        r#"<math display="block"><mn>2</mn><msub><mi mathvariant="normal">H</mi><mn>2</mn></msub><mo>+</mo><msub><mi mathvariant="normal">O</mi><mn>2</mn></msub><mo>→</mo><mn>2</mn><msub><mi mathvariant="normal">H</mi><mn>2</mn></msub><mi mathvariant="normal">O</mi></math>"#,
    ),
    (
        "chemistry-ions",
        r#"<math><msubsup><mi>SO</mi><mn>4</mn><mrow><mn>2</mn><mo>-</mo></mrow></msubsup><mo>+</mo><msup><mi>Ca</mi><mrow><mn>2</mn><mo>+</mo></mrow></msup><mo>→</mo><msub><mi>CaSO</mi><mn>4</mn></msub></math>"#,
    ),
    (
        "paren-around-fraction",
        r#"<math display="block"><mrow><mo>(</mo><mfrac><mi>a</mi><mi>b</mi></mfrac><mo>)</mo></mrow><mo>+</mo><mrow><mo>[</mo><mfrac><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mrow><mi>x</mi><mo>-</mo><mn>1</mn></mrow></mfrac><mo>]</mo></mrow><mo>+</mo><mrow><mo>{</mo><mfrac><mn>1</mn><mn>2</mn></mfrac><mo>}</mo></mrow></math>"#,
    ),
    (
        "tall-delimiters",
        r#"<math display="block"><mrow><mo>(</mo><munderover><mo>∑</mo><mrow><mi>i</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover><msub><mi>x</mi><mi>i</mi></msub><mo>)</mo></mrow><mrow><mo>⟨</mo><mfrac><mfrac><mi>a</mi><mi>b</mi></mfrac><mfrac><mi>c</mi><mi>d</mi></mfrac></mfrac><mo>⟩</mo></mrow><mrow><mo>‖</mo><mi>v</mi><mo>‖</mo></mrow></math>"#,
    ),
    (
        "very-tall-parens",
        r#"<math display="block"><mrow><mo>(</mo><mtable><mtr><mtd><mn>1</mn></mtd></mtr><mtr><mtd><mn>2</mn></mtd></mtr><mtr><mtd><mn>3</mn></mtd></mtr><mtr><mtd><mn>4</mn></mtd></mtr><mtr><mtd><mn>5</mn></mtd></mtr><mtr><mtd><mn>6</mn></mtd></mtr></mtable><mo>)</mo></mrow><mrow><mo>{</mo><mtable><mtr><mtd><mn>1</mn></mtd></mtr><mtr><mtd><mn>2</mn></mtd></mtr><mtr><mtd><mn>3</mn></mtd></mtr><mtr><mtd><mn>4</mn></mtd></mtr><mtr><mtd><mn>5</mn></mtd></mtr><mtr><mtd><mn>6</mn></mtd></mtr></mtable></mrow></math>"#,
    ),
    (
        "accents",
        r#"<math display="block"><mover><mi>x</mi><mo>^</mo></mover><mo>,</mo><mover><mi>a</mi><mo>~</mo></mover><mo>,</mo><mover><mi>v</mi><mo>→</mo></mover><mo>,</mo><mover><mi>y</mi><mo>˙</mo></mover><mo>,</mo><mover><mi>y</mi><mo>¨</mo></mover><mo>,</mo><mover><mi>A</mi><mo>^</mo></mover><mo>,</mo><mover><mi>u</mi><mo>¯</mo></mover><mo>,</mo><mover><mi>f</mi><mo>ˇ</mo></mover></math>"#,
    ),
    (
        "wide-accents",
        r#"<math display="block"><mover><mrow><mi>x</mi><mo>+</mo><mi>y</mi></mrow><mo>^</mo></mover><mo>,</mo><mover><mrow><mi>A</mi><mi>B</mi></mrow><mo>→</mo></mover><mo>,</mo><mover><mrow><mi>a</mi><mi>b</mi><mi>c</mi></mrow><mo>~</mo></mover><mo>,</mo><mover><mrow><mi>z</mi><mo>+</mo><mi>w</mi></mrow><mo>‾</mo></mover></math>"#,
    ),
    (
        "braces",
        r#"<math display="block"><munder><munder><mrow><mi>a</mi><mo>+</mo><mi>b</mi><mo>+</mo><mo>⋯</mo><mo>+</mo><mi>z</mi></mrow><mo>⏟</mo></munder><mrow><mn>26</mn><mtext>&nbsp;terms</mtext></mrow></munder><mo>=</mo><mover><mover><mrow><mi>x</mi><mi>x</mi><mi>x</mi></mrow><mo>⏞</mo></mover><mn>3</mn></mover></math>"#,
    ),
    (
        "labeled-arrow",
        r#"<math display="block"><mi>A</mi><mover><mo>→</mo><mrow><mi>f</mi><mo>∘</mo><mi>g</mi><mo>∘</mo><mi>h</mi></mrow></mover><mi>B</mi></math>"#,
    ),
    (
        "euler",
        r#"<math display="block"><msup><mi>e</mi><mrow><mi>i</mi><mi>π</mi></mrow></msup><mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>"#,
    ),
    (
        "pythagoras",
        r#"<math><msup><mi>a</mi><mn>2</mn></msup><mo>+</mo><msup><mi>b</mi><mn>2</mn></msup><mo>=</mo><msup><mi>c</mi><mn>2</mn></msup></math>"#,
    ),
    (
        "scripts",
        r#"<math display="block"><msubsup><mi>x</mi><mi>i</mi><mn>2</mn></msubsup><mo>+</mo><msub><mi>f</mi><mi>n</mi></msub><mo>+</mo><msup><mi>f</mi><mo>′</mo></msup><mo>+</mo><msup><mi>e</mi><msup><mi>x</mi><mn>2</mn></msup></msup><mo>+</mo><msub><mi>a</mi><msub><mi>i</mi><mi>j</mi></msub></msub><mo>+</mo><msubsup><mi>P</mi><mi>k</mi><mi>T</mi></msubsup></math>"#,
    ),
    (
        "binomial",
        r#"<math display="block"><msup><mrow><mo>(</mo><mi>x</mi><mo>+</mo><mi>y</mi><mo>)</mo></mrow><mi>n</mi></msup><mo>=</mo><munderover><mo>∑</mo><mrow><mi>k</mi><mo>=</mo><mn>0</mn></mrow><mi>n</mi></munderover><mfrac><mrow><mi>n</mi><mo>!</mo></mrow><mrow><mi>k</mi><mo>!</mo><mo>(</mo><mi>n</mi><mo>-</mo><mi>k</mi><mo>)</mo><mo>!</mo></mrow></mfrac><msup><mi>x</mi><mi>k</mi></msup><msup><mi>y</mi><mrow><mi>n</mi><mo>-</mo><mi>k</mi></mrow></msup></math>"#,
    ),
    (
        "mathvariants",
        r#"<math display="block"><mi mathvariant="double-struck">R</mi><mo>,</mo><mi mathvariant="double-struck">N</mi><mo>,</mo><mi mathvariant="script">L</mi><mo>,</mo><mi mathvariant="fraktur">g</mi><mo>,</mo><mi mathvariant="bold">v</mi><mo>,</mo><mi mathvariant="bold-italic">w</mi><mo>,</mo><mi mathvariant="sans-serif">A</mi><mo>,</mo><mi mathvariant="monospace">x</mi><mo>,</mo><mi>α</mi><mo>,</mo><mi>Ω</mi><mo>,</mo><mn mathvariant="bold">42</mn></math>"#,
    ),
    (
        "set-builder",
        r#"<math display="block"><mrow><mo>{</mo><mi>x</mi><mo>∈</mo><mi mathvariant="double-struck">R</mi><mo>|</mo><msup><mi>x</mi><mn>2</mn></msup><mo>&lt;</mo><mn>2</mn><mo>}</mo></mrow></math>"#,
    ),
    (
        "function-def",
        r#"<math display="block"><mi>f</mi><mo>:</mo><mi mathvariant="double-struck">R</mi><mo>→</mo><mi mathvariant="double-struck">R</mi><mo>,</mo><mi>f</mi><mo>(</mo><mi>x</mi><mo>)</mo><mo>=</mo><mi>sin</mi><mo>&#x2061;</mo><mi>x</mi><mo>+</mo><mi>log</mi><mo>&#x2061;</mo><mi>x</mi></math>"#,
    ),
    (
        "derivative",
        r#"<math display="block"><mfrac><mrow><mi>∂</mi><mi>u</mi></mrow><mrow><mi>∂</mi><mi>t</mi></mrow></mfrac><mo>=</mo><mi>α</mi><mrow><mo>(</mo><mfrac><mrow><msup><mi>∂</mi><mn>2</mn></msup><mi>u</mi></mrow><mrow><mi>∂</mi><msup><mi>x</mi><mn>2</mn></msup></mrow></mfrac><mo>+</mo><mfrac><mrow><msup><mi>∂</mi><mn>2</mn></msup><mi>u</mi></mrow><mrow><mi>∂</mi><msup><mi>y</mi><mn>2</mn></msup></mrow></mfrac><mo>)</mo></mrow></math>"#,
    ),
    (
        "maxwell",
        r#"<math display="block"><mo>∇</mo><mo>×</mo><mi mathvariant="bold">E</mi><mo>=</mo><mo>-</mo><mfrac><mrow><mi>∂</mi><mi mathvariant="bold">B</mi></mrow><mrow><mi>∂</mi><mi>t</mi></mrow></mfrac></math>"#,
    ),
    (
        "contour-integral",
        r#"<math display="block"><msub><mo>∮</mo><mi>C</mi></msub><mi mathvariant="bold">F</mi><mo>·</mo><mi>d</mi><mi mathvariant="bold">r</mi><mo>=</mo><munder><mo>∬</mo><mi>S</mi></munder><mrow><mo>(</mo><mo>∇</mo><mo>×</mo><mi mathvariant="bold">F</mi><mo>)</mo></mrow><mo>·</mo><mi>d</mi><mi mathvariant="bold">S</mi></math>"#,
    ),
    (
        "fallback-text",
        r#"<math display="block"><mtext>速度</mtext><mo>=</mo><mfrac><mtext>距離</mtext><mtext>時間</mtext></mfrac><mo>,</mo><mi>x</mi><mo>=</mo><mtext>😀</mtext></math>"#,
    ),
    (
        "phantom-and-space",
        r#"<math display="block"><mi>a</mi><mphantom><mi>b</mi><mo>+</mo></mphantom><mi>c</mi><mspace width="1em"/><mi>d</mi><mpadded lspace="0.5em" width="+1em"><mi>e</mi></mpadded><mi>f</mi></math>"#,
    ),
    (
        "script-levels",
        r#"<math display="block"><msup><mn>2</mn><msup><mn>2</mn><msup><mn>2</mn><msup><mn>2</mn><mn>2</mn></msup></msup></msup></msup><mo>,</mo><mfrac><mi>a</mi><mi>b</mi></mfrac><mo>,</mo><msup><mi>e</mi><mfrac><mi>a</mi><mi>b</mi></mfrac></msup></math>"#,
    ),
    (
        "inline-paragraph-math",
        r#"<math><mi>P</mi><mrow><mo>(</mo><mi>A</mi><mo>∣</mo><mi>B</mi><mo>)</mo></mrow><mo>=</mo><mfrac><mrow><mi>P</mi><mo>(</mo><mi>B</mi><mo>∣</mo><mi>A</mi><mo>)</mo><mi>P</mi><mo>(</mo><mi>A</mi><mo>)</mo></mrow><mrow><mi>P</mi><mo>(</mo><mi>B</mi><mo>)</mo></mrow></mfrac></math>"#,
    ),
];

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gallery");
    std::fs::create_dir_all(&dir).expect("create gallery dir");
    for (i, (name, mathml)) in SAMPLES.iter().enumerate() {
        let layout = inza_math::layout(mathml, 32.0).unwrap_or_else(|e| panic!("{name}: {e}"));
        let path = dir.join(format!("{:02}-{name}.svg", i + 1));
        std::fs::write(&path, inza_math::svg::to_svg(&layout)).expect("write svg");
    }
    println!("wrote {} samples to {}", SAMPLES.len(), dir.display());
}
