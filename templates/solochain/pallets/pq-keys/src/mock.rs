use crate as pallet_pq_keys;
use frame_support::{derive_impl, traits::Everything};
use frame_system::EnsureRoot;
use sp_core::H256;
use sp_runtime::{
	traits::{BlakeTwo256, IdentityLookup},
	AccountId32, BuildStorage, MultiSignature,
};

type Block = frame_system::mocking::MockBlock<Test>;

frame_support::construct_runtime!(
	pub enum Test
	{
		System: frame_system,
		PqKeys: pallet_pq_keys,
	}
);

frame_support::parameter_types! {
	/// Prices that show up as digits: a weight's last three digits are its writes, then its reads.
	pub const CountedDbWeight: frame_support::weights::RuntimeDbWeight =
		frame_support::weights::RuntimeDbWeight { read: 1, write: 100 };
}

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type BaseCallFilter = Everything;
	type DbWeight = CountedDbWeight;
	type Hash = H256;
	type Hashing = BlakeTwo256;
	type AccountId = AccountId32;
	type Lookup = IdentityLookup<Self::AccountId>;
	type Block = Block;
}

impl pallet_pq_keys::Config for Test {
	type RuntimeEvent = RuntimeEvent;
	type RuntimeCall = RuntimeCall;
	type AdminOrigin = EnsureRoot<AccountId32>;
	type OwnerSignature = MultiSignature;
	type WeightInfo = ();
	#[cfg(feature = "runtime-benchmarks")]
	type BenchmarkHelper = crate::KeystoreSr25519;
}

/// The genesis hash the tests run under (frame-system writes block 0's hash at block 1).
pub const GENESIS: H256 = H256::repeat_byte(0x4d);

pub fn new_test_ext() -> sp_io::TestExternalities {
	let t = frame_system::GenesisConfig::<Test>::default().build_storage().unwrap();
	let mut ext = sp_io::TestExternalities::new(t);
	ext.register_extension(sp_keystore::KeystoreExt::new(sp_keystore::testing::MemoryKeystore::new()));
	ext.execute_with(|| {
		frame_system::BlockHash::<Test>::insert(0u64, GENESIS);
		System::set_block_number(1);
	});
	ext
}
