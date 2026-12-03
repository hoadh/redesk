//! LastRect (-224): no payload; the FramebufferUpdate ends here whatever its announced count.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use super::RectOutcome;

pub fn last_rect() -> RectOutcome {
    RectOutcome::LastRect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_the_update() {
        assert_eq!(last_rect(), RectOutcome::LastRect);
    }
}
