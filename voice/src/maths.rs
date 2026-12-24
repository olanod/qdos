//! The few operations the model is made of, on rows of numbers. In plain Rust: what the
//! processor does several of at a time is written so that the compiler sees it.

use core::{
    f32::consts::FRAC_1_SQRT_2,
    ops::Range,
    slice::{ChunksExact, ChunksExactMut},
};

/// The parts each attention is split into.
pub const HEADS: usize = 8;

/// Numbers in rows of one width.
#[derive(Clone, Default)]
pub struct Rows {
    width: usize,
    numbers: Vec<f32>,
}

impl Rows {
    pub fn new(width: usize, numbers: Vec<f32>) -> Self {
        Self { width, numbers }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn len(&self) -> usize {
        self.numbers.len() / self.width.max(1)
    }

    pub fn iter(&self) -> ChunksExact<'_, f32> {
        self.numbers.chunks_exact(self.width.max(1))
    }

    pub fn iter_mut(&mut self) -> ChunksExactMut<'_, f32> {
        self.numbers.chunks_exact_mut(self.width.max(1))
    }

    /// `len` rows from `first` on, or as many as there are.
    pub fn part(&self, first: usize, len: usize) -> Self {
        Self::new(self.width, self.iter().skip(first).take(len).flatten().copied().collect())
    }

    /// Every run of `len` rows, one beginning each `step` rows.
    pub fn runs(&self, len: usize, step: usize) -> impl Iterator<Item = &[f32]> {
        self.numbers.windows(len * self.width).step_by(step * self.width)
    }

    /// Adds the rows of `more` at the end. They are as wide as these, unless these are none yet.
    pub fn append(&mut self, mut more: Rows) {
        self.width = more.width;
        self.numbers.append(&mut more.numbers);
    }

    /// Takes the first `len` rows out, or as many as there are.
    pub fn take(&mut self, len: usize) -> Self {
        let end = (len * self.width).min(self.numbers.len());
        Self::new(self.width, self.numbers.drain(..end).collect())
    }

    /// The sum of the two, number by number.
    pub fn plus(mut self, other: &Rows) -> Self {
        self.numbers.iter_mut().zip(&other.numbers).for_each(|(a, b)| *a += b);
        self
    }

    pub fn map(mut self, f: impl Fn(f32) -> f32) -> Self {
        self.numbers.iter_mut().for_each(|x| *x = f(*x));
        self
    }

    /// The part of head `h` in each row of `range`, for heads of `head` numbers.
    fn heads(&self, head: usize, h: usize, range: &Range<usize>) -> impl Iterator<Item = &[f32]> {
        self.numbers.chunks_exact(head).skip(range.start * HEADS + h).step_by(HEADS).take(range.len())
    }
}

/// `a * b + c`, in one step where the processor always has one.
fn mul_add(a: f32, b: f32, c: f32) -> f32 {
    match cfg!(any(target_arch = "aarch64", target_feature = "fma")) {
        true => a.mul_add(b, c),
        false => a * b + c,
    }
}

/// Adds the products of `a` and `b`, number by number.
fn add_products<const N: usize>(sums: &mut [f32; N], a: &[f32; N], b: &[f32; N]) {
    for ((sum, a), b) in sums.iter_mut().zip(a).zip(b) {
        *sum = mul_add(*a, *b, *sum);
    }
}

/// The sum of the products of `a` and `b`, made as 32 sums side by side.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<32>(), b.as_chunks::<32>());
    let mut sums = [0.0; 32];
    a.iter().zip(b).for_each(|(a, b)| add_products(&mut sums, a, b));
    sums.iter().sum::<f32>() + a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum::<f32>()
}

/// The same for `a` and each of the sixteen columns of `b`, also made as 32 sums.
fn dots(a: &[f32], b: &[[f32; 16]]) -> [f32; 16] {
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks(), b.as_chunks());
    let (mut even, mut odd) = ([0.0; 16], [0.0; 16]);
    for ([a, next_a], [b, next_b]) in a.iter().zip(b) {
        add_products(&mut even, &[*a; 16], b);
        add_products(&mut odd, &[*next_a; 16], next_b);
    }
    a_rest.iter().zip(b_rest).for_each(|(a, b)| add_products(&mut even, &[*a; 16], b));
    even.iter_mut().zip(odd).for_each(|(even, odd)| *even += odd);
    even
}

/// Each output is the sum of the inputs, each times its weight, and of a constant if
/// there is one.
pub struct Linear {
    /// A row of weights for each output.
    pub weights: Rows,
    constants: Option<Rows>,
}

impl Linear {
    pub fn new(weights: Rows, constants: Option<Rows>) -> Self {
        Self { weights, constants }
    }

    pub fn forward(&self, x: &Rows) -> Rows {
        self.each(x.iter())
    }

    /// The outputs for each of `inputs`, as a row.
    pub fn each<'a>(&self, inputs: impl Iterator<Item = &'a [f32]>) -> Rows {
        let inputs: Vec<_> = inputs.collect();
        let width = self.weights.len();
        let mut sums = Rows::new(width, vec![0.0; inputs.len() * width]);
        // Sixteen at a time, so that the weights, more than the processor keeps at hand,
        // are read once for all of them.
        for (inputs, sums) in inputs.chunks(16).zip(sums.numbers.chunks_mut(16 * width)) {
            if let [x] = inputs {
                sums.iter_mut().zip(self.weights.iter()).for_each(|(sum, weights)| *sum = dot(weights, x));
                continue;
            }
            let mut columns = vec![[0.0; 16]; self.weights.width];
            for (i, input) in inputs.iter().enumerate() {
                columns.iter_mut().filter_map(|row| row.get_mut(i)).zip(*input).for_each(|(at, x)| *at = *x);
            }
            for (output, weights) in self.weights.iter().enumerate() {
                let column = sums.iter_mut().skip(output).step_by(width);
                column.zip(dots(weights, &columns)).for_each(|(at, sum)| *at = sum);
            }
        }
        if let Some(constants) = &self.constants {
            sums.iter_mut().for_each(|row| row.iter_mut().zip(&constants.numbers).for_each(|(a, b)| *a += b));
        }
        sums
    }
}

/// Moves and scales each row to a mean of 0 and a variance of 1, and then each number by
/// its column's scale.
pub struct Norm(Rows);

impl Norm {
    pub fn new(scales: Rows) -> Self {
        Self(scales)
    }

    pub fn forward(&self, x: &Rows) -> Rows {
        let mut x = x.clone();
        for row in x.iter_mut() {
            let n = row.len() as f32;
            let mean = row.iter().sum::<f32>() / n;
            let variance = row.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / n;
            let by = 1.0 / (variance + 1e-5).sqrt();
            row.iter_mut().zip(&self.0.numbers).for_each(|(x, scale)| *x = (*x - mean) * by * scale);
        }
        x
    }
}

/// Lets large numbers through and holds small and negative ones back, on a smooth curve: GELU.
pub fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + libm::erff(x * FRAC_1_SQRT_2))
}

/// The same on another curve: SiLU.
pub fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}

/// What an attention looks at: the keys and values of each frame or token so far.
#[derive(Default)]
pub struct Seen {
    keys: Rows,
    values: Rows,
}

impl Seen {
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Forgets the first `len`.
    pub fn forget(&mut self, len: usize) {
        self.keys.take(len);
        self.values.take(len);
    }
}

/// Finds for a row what matters to it in the rows seen. Each of those has a key and a value;
/// the row asks with a query, and gets the mean of the values, each weighed by how well its
/// key answers. In [`HEADS`] parts, each on its own share of the numbers.
pub struct Attention {
    pub query: Linear,
    pub key: Linear,
    pub value: Linear,
    pub output: Linear,
}

impl Attention {
    /// Adds the rows of `x` to what is seen, each key turned by `turn` if there is one.
    pub fn see(&self, x: &Rows, turn: Option<&Turn>, seen: &mut Seen) {
        seen.keys.append(Turn::apply(turn, self.key.forward(x)));
        seen.values.append(self.value.forward(x));
    }

    /// For each row of `x`, a mean of the values seen in the range that `sees` gives for
    /// it, each weighed by how well its key answers the row's query.
    pub fn attend(&self, x: &Rows, turn: Option<&Turn>, seen: &Seen, sees: impl Fn(usize) -> Range<usize>) -> Rows {
        let queries = Turn::apply(turn, self.query.forward(x));
        let head = queries.width / HEADS;
        let scale = 1.0 / (head as f32).sqrt();
        let mut means = Rows::new(queries.width, vec![0.0; queries.numbers.len()]);
        let mut weights = Vec::new();
        for (i, (queries, means)) in queries.iter().zip(means.iter_mut()).enumerate() {
            let range = sees(i);
            for (h, (query, mean)) in queries.chunks_exact(head).zip(means.chunks_exact_mut(head)).enumerate() {
                weights.clear();
                weights.extend(seen.keys.heads(head, h, &range).map(|key| dot(query, key) * scale));
                let most = weights.iter().copied().fold(f32::MIN, f32::max);
                weights.iter_mut().for_each(|weight| *weight = (*weight - most).exp());
                let by = 1.0 / weights.iter().sum::<f32>();
                for (weight, value) in weights.iter().zip(seen.values.heads(head, h, &range)) {
                    mean.iter_mut().zip(value).for_each(|(sum, value)| *sum = mul_add(weight * by, *value, *sum));
                }
            }
        }
        self.output.forward(&means)
    }
}

/// Where a token stands, as a rotation of the pairs in the first four fifths of each
/// head: the sine and cosine for each.
pub struct Turn(Vec<(f32, f32)>);

impl Turn {
    /// For rows of `width` numbers.
    pub fn at(position: usize, width: usize) -> Self {
        let pairs = width / HEADS * 4 / 5 / 2;
        // The later the pair, the slower it turns, down to one ten thousandth.
        let angle = |i| position as f64 / 10_000f64.powf(i as f64 / pairs as f64);
        Self((0..pairs).map(|i| angle(i).sin_cos()).map(|(sin, cos)| (sin as f32, cos as f32)).collect())
    }

    fn apply(turn: Option<&Self>, mut rows: Rows) -> Rows {
        let Some(Self(turn)) = turn else { return rows };
        let head = (rows.width / HEADS).max(1);
        for part in rows.numbers.chunks_exact_mut(head) {
            for ([a, b], (sin, cos)) in part.as_chunks_mut().0.iter_mut().zip(turn) {
                (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4 * b.abs().max(1.0)
    }

    /// For each way to go through the inputs, one by one and by sixteen, and for widths that
    /// leave a rest in both, the outputs are the plain sums.
    #[test]
    fn a_linear_layer_is_its_plain_sums() {
        let mut number = fake::numbers();
        let mut rows = |width, len| Rows::new(width, (0..width * len).map(|_| number()).collect());
        for width in [1, 31, 32, 80, 101] {
            for len in [0, 1, 2, 16, 17, 35] {
                let (x, weights, constants) = (rows(width, len), rows(width, 7), rows(7, 1));
                let linear = Linear::new(weights.clone(), Some(constants.clone()));
                let made = linear.forward(&x);
                assert_eq!((made.len(), made.width()), (len, 7));
                for (made, x) in made.iter().zip(x.iter()) {
                    for ((made, weights), constant) in made.iter().zip(weights.iter()).zip(&constants.numbers) {
                        let plain: f32 = weights.iter().zip(x).map(|(a, b)| a * b).sum();
                        assert!(near(*made, plain + constant), "{width} wide, {len} long");
                    }
                }
            }
        }
    }

    /// A query that all keys answer alike finds the plain mean of the values in its range, and
    /// one that a key answers far better finds that key's value.
    #[test]
    fn an_attention_weighs_values_by_their_keys() {
        let same = || Linear::new(Rows::new(8, (0..64).map(|i| f32::from(u8::from(i % 9 == 0))).collect()), None);
        let attention = Attention { query: same(), key: same(), value: same(), output: same() };
        let mut seen = Seen::default();
        attention.see(&Rows::new(8, [[0.0; 8], [1.0; 8]].concat()), None, &mut seen);
        let found = |query: f32, range: Range<usize>, value: f32| {
            let found = attention.attend(&Rows::new(8, vec![query; 8]), None, &seen, |_| range.clone());
            found.len() == 1 && found.iter().flatten().all(|mean| near(*mean, value))
        };
        assert!(found(0.0, 0..2, 0.5));
        assert!(found(100.0, 0..2, 1.0));
        assert!(found(100.0, 0..1, 0.0));
    }

    #[test]
    fn a_norm_takes_out_the_mean_and_the_size() {
        let norm = Norm(Rows::new(4, vec![1.0, 1.0, 1.0, 2.0]));
        let made = norm.forward(&Rows::new(4, vec![1.0, 1.0, 3.0, 3.0, 70.0, 70.0, 90.0, 90.0]));
        let expected = [-1.0, -1.0, 1.0, 2.0];
        assert!(made.iter().all(|row| row.iter().zip(expected).all(|(a, b)| near(*a, b))));
    }

    #[test]
    fn the_activations_are_what_they_are_known_to_be() {
        assert!(near(gelu(1.0), 0.841_345) && near(gelu(-1.0), -0.158_655) && gelu(0.0) == 0.0);
        assert!(near(silu(1.0), 0.731_059) && near(silu(-1.0), -0.268_941));
    }

    /// A pair turned keeps its length, the first by one radian for each position, and the
    /// last fifth of a head stays as it is.
    #[test]
    fn a_turn_rotates_pairs() {
        let rows = Rows::new(80, vec![1.0; 80]);
        let turned = Turn::apply(Some(&Turn::at(3, 80)), rows);
        for head in turned.numbers.chunks_exact(10) {
            assert!(near(head[0], 3f32.cos() - 3f32.sin()) && near(head[1], 3f32.cos() + 3f32.sin()));
            assert!(head[..8].chunks_exact(2).all(|pair| near(pair[0] * pair[0] + pair[1] * pair[1], 2.0)));
            assert_eq!(head[8..], [1.0, 1.0]);
        }
    }
}
