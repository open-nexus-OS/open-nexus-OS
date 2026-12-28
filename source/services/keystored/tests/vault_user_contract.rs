// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Contract tests of the vault's part 2 (RFC-0138): the login password, its proof and
//!   grants, the attempts, showing an item, the list, sessiond's login check — over a scripted
//!   host and one fake store. One binary; its modules lie in `tests/vault_user/`
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: this file is the coverage; all values are synthetic
//!
//!   - `proof`: who may prove, the attempts and the wait, what "no password" may be concluded
//!     from, the derivation's memory, the canary through every line, error and `Debug`
//!   - `password`: setting, changing and removing it; what a credential must be
//!   - `shown`: an item's reveal part for a grant, the grant's ends, the list
//!   - `login`: sessiond's check
//!   - `cut`: `user_set` cut after every single write, then started again

#[path = "vault_user/world.rs"]
mod world;

#[path = "vault_user/cut.rs"]
mod cut;
#[path = "vault_user/login.rs"]
mod login;
#[path = "vault_user/password.rs"]
mod password;
#[path = "vault_user/proof.rs"]
mod proof;
#[path = "vault_user/shown.rs"]
mod shown;
