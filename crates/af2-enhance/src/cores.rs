// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Matrix products on the card's tensor cores (cooperative matrices), for
//! the models whose `spec` says `"half": true`.
//!
//! The cores take 16-bit factors only; the sums stay in 32-bit. That is
//! about a quarter off a Denoise chunk, for a difference from the full
//! product 78 to 100 dB below the sound. So it is a model's own choice, made
//! where a blind listening test found nothing to hear (docs/decisions.md).
//! On a card without such cores (or off Vulkan) the full product is used,
//! as for every other model. `AF2_CORES=0` turns it off.

use std::sync::OnceLock;

use burn::tensor::{DType, Device, Distribution, Tensor};
use burn_backend::cubecl::dtype_to_storage_type;
use burn_backend::TensorMetadata;
use burn_cubecl::Cube;
use cubecl::ir::{ElemType, FloatKind};
use cubek::matmul::{definition::MatmulElems, multi_level, strategy::Strategy};
use cubek::std::InputBinding;

/// Whether weights (.., k, n) are large enough to gain. Smaller ones stay in
/// full, exact: rounding them would cost accuracy and save nothing.
pub fn worth(w: &[usize]) -> bool {
    w.len() >= 2 && w[w.len() - 2..].iter().all(|&n| n >= 64)
}

/// Whether this card's tensor cores can be used: it says it has them, and a
/// product on them comes out right (checked once).
pub fn ready(d: &Device) -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        if std::env::var("AF2_CORES").is_ok_and(|v| v == "0") {
            return false;
        }
        std::panic::catch_unwind(|| check(d)).ok().flatten().is_some_and(|e| e < 1e-5)
    })
}

/// The power of the cores' error on a product of noise, against the
/// product's own; `None` where the card has no such cores.
fn check(d: &Device) -> Option<f32> {
    let a = Tensor::<2>::random([2048, 384], Distribution::Normal(0.0, 1.0), d);
    let b = Tensor::<2>::random([384, 1536], Distribution::Normal(0.0, 0.05), d);
    if a.clone().try_into_primitive::<Cube>().ok()?.client.properties().features.matmul.cmma.is_empty() {
        return None;
    }
    let want = a.clone().matmul(b.clone());
    let e = product(&a, &b.cast(DType::F16))? - want.clone();
    let p = |t: Tensor<2>| t.powi_scalar(2).mean().into_scalar::<f32>();
    let r = p(e) / p(want);
    r.is_finite().then_some(r)
}

/// `a · b` for a `b` already in 16-bit: on the cores where the product is
/// large enough to gain, else in full.
pub fn matmul<const N: usize>(a: Tensor<N>, b: &Tensor<N>) -> Tensor<N> {
    let (da, db) = (a.dims(), b.dims());
    let fits = da[..N - 2] == db[..N - 2] && da[N - 2] >= 512 && worth(&db);
    if let Some(y) = fits.then(|| product(&a, b)).flatten() {
        return y;
    }
    a.matmul(b.clone().cast(DType::F32))
}

/// `a · b` (.., rows x k, k x n) on the cores, `b` in 16-bit.
fn product<const N: usize>(a: &Tensor<N>, b: &Tensor<N>) -> Option<Tensor<N>> {
    let a = a.clone().cast(DType::F16).try_into_primitive::<Cube>().ok()?;
    let b = b.clone().try_into_primitive::<Cube>().ok()?;
    let mut shape = a.shape();
    shape[N - 1] = b.shape()[N - 1];
    let out = burn_cubecl::ops::numeric::empty_device_dtype(a.client.clone(), a.device.clone(), shape, DType::F32);
    let t = dtype_to_storage_type(DType::F16);
    let mut d = MatmulElems::from_single_dtype(t);
    let full = ElemType::Float(FloatKind::F32);
    (d.acc_register, d.acc_stage, d.acc_global) = (full, full, full);
    let how = Strategy::MultiLevel(multi_level::Strategy::DoubleCyclicCmma(Default::default()));
    let client = a.client.clone();
    let (a, b) = (InputBinding::new(a.binding(), t), InputBinding::new(b.binding(), t));
    cubek::matmul::launch::launch_ref(&how, &client, a, b, out.clone().binding(), &mut d).ok()?;
    Some(Tensor::from_primitive::<Cube>(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_layers_stay_exact() {
        assert!(worth(&[384, 1536]) && worth(&[7, 64, 128]));
        assert!(!worth(&[384, 8]) && !worth(&[7, 16, 384]));
    }

    /// Without a card, or on one without tensor cores, there is nothing to
    /// check but that asking doesn't fail.
    #[test]
    fn the_cores_product_is_the_full_one() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        let r = ready(&d);
        eprintln!("tensor cores: {r}");
        let db = |y: Tensor<3>, want: Tensor<3>| {
            let p = |t: Tensor<3>| t.powi_scalar(2).mean().into_scalar::<f32>();
            10.0 * (p(y - want.clone()) / p(want)).log10()
        };
        // Large enough for the cores, and too small for them.
        for rows in [1000, 40] {
            let a = Tensor::<3>::random([3, rows, 128], Distribution::Normal(0.0, 1.0), &d);
            let b = Tensor::<3>::random([3, 128, 256], Distribution::Normal(0.0, 0.1), &d);
            let e = db(matmul(a.clone(), &b.clone().cast(DType::F16)), a.matmul(b));
            assert!(e < -55.0, "{rows} rows: {e:.1} dB");
        }
    }
}
