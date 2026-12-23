//! f32 max / min / clamp as calls. The compiler copies the ones of core into
//! every place that uses them (28 bytes each, 142 places: the Cortex-M4F has
//! no instruction for them), and nothing says so in the source. The values
//! are core's, a NaN operand included. A loop over samples or pixels uses
//! core's own.

pub trait F32Ops {
    fn fmax(self, o: f32) -> f32;
    fn fmin(self, o: f32) -> f32;
    fn fclamp(self, lo: f32, hi: f32) -> f32;
}

impl F32Ops for f32 {
    #[inline(never)] // size
    fn fmax(self, o: f32) -> f32 {
        self.max(o)
    }

    #[inline(never)] // size
    fn fmin(self, o: f32) -> f32 {
        self.min(o)
    }

    #[inline(never)] // size
    fn fclamp(self, lo: f32, hi: f32) -> f32 {
        self.clamp(lo, hi)
    }
}
