//! The caller's location and its resolution (`location.py`): the
//! capture's filesystem leaves ([`leaves`]), the uncached capture
//! ([`capture`]) and its live steps over the ported readers ([`steps`]).

pub mod capture;
pub mod leaves;
pub mod remotes_live;
pub mod steps;
