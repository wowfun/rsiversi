mod removal;
mod state;
pub(in crate::runtime) use removal::{RegistrationRemoval, RemovalAction};
pub(in crate::runtime) use state::RegistrationEffect;
pub(crate) use state::RegistrationOwnership;
