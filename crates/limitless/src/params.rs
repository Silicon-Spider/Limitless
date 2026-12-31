//! Registry of tunable numbers.
//!
//! Every constant that could plausibly be tuned is declared exactly once, next
//! to the code that uses it, with a default, a sensible range and a step:
//!
//! ```text
//! parameters! {
//!     pub mod search in "search" {
//!         /// Reduction per doubling of depth, in 1/1024 ply.
//!         lmr_depth = 512, 200..=1200, step 40;
//!     }
//! }
//! ```
//!
//! which is read as `search::lmr_depth()`. In a normal build that is a constant
//! and costs nothing. With the `tune` feature every parameter becomes a runtime
//! value that shows up as an engine option, which is what the SPSA tuner in
//! `lab` works with. `step` is the size of perturbation that should make a
//! measurable difference in play (roughly a few Elo); the tuner derives its
//! gains from it.

/// Description of one parameter.
#[derive(Clone, Copy, Debug)]
pub struct Parameter {
    /// Unique name, `group.name`.
    pub name: &'static str,
    pub default: i32,
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

/// Declares a module of parameters. See the module documentation.
#[macro_export]
macro_rules! parameters {
    ($(#[$outer:meta])* $vis:vis mod $module:ident in $group:literal {
        $( $(#[$doc:meta])* $name:ident = $default:literal, $min:literal ..= $max:literal, step $step:literal; )*
    }) => {
        $(#[$outer])*
        #[allow(non_upper_case_globals)]
        $vis mod $module {
            #[allow(unused_imports)]
            use $crate::params::Parameter;

            #[allow(non_camel_case_types, clippy::enum_variant_names)]
            #[derive(Clone, Copy)]
            enum Index { $($name),* }

            pub static TABLE: &[Parameter] = &[
                $( Parameter {
                    name: concat!($group, ".", stringify!($name)),
                    default: $default,
                    min: $min,
                    max: $max,
                    step: $step,
                } ),*
            ];

            #[cfg(feature = "tune")]
            pub static VALUES: [std::sync::atomic::AtomicI32; TABLE_LEN] =
                [ $( std::sync::atomic::AtomicI32::new($default) ),* ];
            #[cfg(feature = "tune")]
            const TABLE_LEN: usize = [ $( Index::$name as usize ),* ].len();

            $(
                $(#[$doc])*
                #[inline(always)]
                pub fn $name() -> i32 {
                    #[cfg(feature = "tune")]
                    { VALUES[Index::$name as usize].load(std::sync::atomic::Ordering::Relaxed) }
                    #[cfg(not(feature = "tune"))]
                    { let _ = Index::$name; $default }
                }
            )*

            // Compile-time sanity: defaults must lie within their range.
            $( const _: () = assert!(
                $min <= $default && $default <= $max && $step > 0,
                concat!("bad parameter declaration: ", stringify!($name))
            ); )*
        }
    };
}

#[cfg(test)]
mod tests {
    parameters! {
        mod sample in "sample" {
            /// Documentation is allowed.
            alpha = 5, 0..=10, step 1;
            beta = -3, -30..=30, step 4;
        }
    }

    #[test]
    fn accessors_and_table_agree() {
        assert_eq!((sample::alpha(), sample::beta()), (5, -3));
        assert_eq!(sample::TABLE.len(), 2);
        assert_eq!(sample::TABLE[1].name, "sample.beta");
        assert_eq!(sample::TABLE[1].default, -3);
        assert_eq!((sample::TABLE[1].min, sample::TABLE[1].max), (-30, 30));
    }
}
