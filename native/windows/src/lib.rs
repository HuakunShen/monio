//! Windows backends, approval dialog, cursor overlay, and media probe skeleton.
//! Features are strictly additive (negated feature gates are forbidden).

#[cfg(all(windows, feature = "desktop"))]
pub mod desktop;

#[cfg(feature = "annotation")]
pub mod annotation;

#[cfg(feature = "wgc")]
pub mod wgc {
    #[cfg(test)]
    mod tests {
        #[test]
        fn feature_is_built() {}
    }
}

#[cfg(feature = "approver")]
pub mod approver {
    #[cfg(test)]
    mod tests {
        #[test]
        fn feature_is_built() {}
    }
}

#[cfg(feature = "cursor")]
pub mod cursor {
    #[cfg(test)]
    mod tests {
        #[test]
        fn feature_is_built() {}
    }
}

#[cfg(feature = "media-probe")]
pub mod media_probe {
    #[cfg(test)]
    mod tests {
        #[test]
        fn feature_is_built() {}
    }
}

#[cfg(feature = "test-bins")]
pub mod test_bins {
    #[cfg(test)]
    mod tests {
        #[test]
        fn feature_is_built() {}
    }
}
