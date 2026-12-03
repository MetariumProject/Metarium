//! Namespaces: channels that hold channels, governed recursively by their admins (actants).

use crate::{
	mock::*, ChannelMembership, ChannelParent, ChannelSealed, Channels, Error, Event,
	NamespaceChannels, NamespaceChildCount, MAX_NAMESPACE_DEPTH, ROLE_CONFIGURATOR, ROLE_CUSTODIAN,
	ROLE_MAKER,
};
use frame_support::{assert_noop, assert_ok};

/// The chain's custodian node (scribe + custodian-set); creates root channels.
const CUSTODIAN: u64 = 1;
/// The configurator of the root channels.
const CONF: u64 = 2;
/// An admin of /padimai (an actant of the /padimai namespace channel).
const PADIMAI_ADMIN: u64 = 3;
/// An admin of /padimai/parann only.
const PARANN_ADMIN: u64 = 4;
/// A scribe with no role anywhere.
const STRANGER: u64 = 5;
/// A member (listener) to be seated.
const MEMBER: u64 = 6;
/// Not a scribe at all.
const NON_SCRIBE: u64 = 7;

fn scribe(who: u64) {
	assert_ok!(Metarium::force_add_node_to_scribe_set(RuntimeOrigin::root(), who));
}

fn events() -> Vec<Event<Test>> {
	let out = System::events()
		.into_iter()
		.filter_map(|r| if let RuntimeEvent::Metarium(e) = r.event { Some(e) } else { None })
		.collect();
	System::reset_events();
	out
}

/// Root channel by the custodian node, configured by CONF. Returns its id.
fn root_channel() -> u64 {
	assert_ok!(Metarium::channel_added(RuntimeOrigin::signed(CUSTODIAN), CONF));
	crate::TotalChannels::<Test>::get().unwrap()
}

/// /padimai (ch1, a namespace, admin PADIMAI_ADMIN) ⟶ /padimai/parann (ch2, a namespace, admin
/// PARANN_ADMIN) ⟶ a book (ch3) under parann. Returns (padimai, parann, book).
fn tree() -> (u64, u64, u64) {
	System::set_block_number(1);
	for who in [CUSTODIAN, CONF, PADIMAI_ADMIN, PARANN_ADMIN, STRANGER, MEMBER] {
		scribe(who);
	}
	assert_ok!(Metarium::force_add_node_to_custodian_set(RuntimeOrigin::root(), CUSTODIAN));

	let padimai = root_channel();
	assert_ok!(Metarium::channel_namespace_marked(RuntimeOrigin::signed(CUSTODIAN), padimai, true));
	assert_ok!(Metarium::node_added_to_channel_actant_set(
		RuntimeOrigin::signed(CONF),
		padimai,
		PADIMAI_ADMIN
	));

	// the padimai admin creates /padimai/parann itself (delegated creation), marks it a namespace and
	// seats parann's admin
	assert_ok!(Metarium::channel_added_under(RuntimeOrigin::signed(PADIMAI_ADMIN), padimai, CONF));
	let parann = crate::TotalChannels::<Test>::get().unwrap();
	assert_ok!(Metarium::channel_namespace_marked(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, true));
	assert_ok!(Metarium::node_added_to_channel_actant_set(
		RuntimeOrigin::signed(PADIMAI_ADMIN),
		parann,
		PARANN_ADMIN
	));

	// parann's admin creates a book under parann
	assert_ok!(Metarium::channel_added_under(RuntimeOrigin::signed(PARANN_ADMIN), parann, CONF));
	let book = crate::TotalChannels::<Test>::get().unwrap();
	events();
	(padimai, parann, book)
}

#[test]
fn delegated_creation_places_the_channel_and_keeps_the_chain_custodian() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, book) = tree();
		assert_eq!(ChannelParent::<Test>::get(parann), Some(padimai));
		assert_eq!(ChannelParent::<Test>::get(book), Some(parann));
		assert_eq!(NamespaceChildCount::<Test>::get(padimai), 1);
		assert_eq!(NamespaceChildCount::<Test>::get(parann), 1);
		let info = Channels::<Test>::get(book).unwrap();
		// custody stays with the chain's custodian node; the delegated creator is the maker
		assert_eq!(info.custodian, CUSTODIAN);
		assert_eq!(info.maker, PARANN_ADMIN);
		assert_eq!(info.configurator, CONF);
		assert_eq!(ChannelMembership::<Test>::get(CUSTODIAN, book), ROLE_CUSTODIAN);
		assert_eq!(ChannelMembership::<Test>::get(PARANN_ADMIN, book), ROLE_MAKER);
		assert_eq!(ChannelMembership::<Test>::get(CONF, book), ROLE_CONFIGURATOR);
	});
}

#[test]
fn governance_is_recursive() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, book) = tree();
		// two levels up: the padimai admin seats a member on a book under parann
		assert_ok!(Metarium::node_added_to_channel_listener_set(
			RuntimeOrigin::signed(PADIMAI_ADMIN),
			book,
			MEMBER
		));
		assert_ok!(Metarium::node_added_to_channel_actant_set(
			RuntimeOrigin::signed(PADIMAI_ADMIN),
			book,
			MEMBER
		));
		assert_ok!(Metarium::node_removed_from_channel_actant_set(
			RuntimeOrigin::signed(PARANN_ADMIN),
			book,
			MEMBER
		));
		assert_ok!(Metarium::channel_pause_toggled(RuntimeOrigin::signed(PADIMAI_ADMIN), book, true));
		assert_ok!(Metarium::channel_configurator_updated(
			RuntimeOrigin::signed(PARANN_ADMIN),
			book,
			STRANGER
		));
		assert!(Metarium::is_namespace_governor(&PADIMAI_ADMIN, book));
		assert!(Metarium::is_namespace_governor(&PADIMAI_ADMIN, parann));
		assert!(Metarium::is_namespace_governor(&PARANN_ADMIN, book));
		let _ = padimai;
	});
}

#[test]
fn governance_never_reaches_up_or_sideways() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, _book) = tree();
		// parann's admin does not govern parann itself (its admins live one level up) …
		assert!(!Metarium::is_namespace_governor(&PARANN_ADMIN, parann));
		assert_noop!(
			Metarium::node_added_to_channel_actant_set(RuntimeOrigin::signed(PARANN_ADMIN), parann, MEMBER),
			Error::<Test>::CallForbidden
		);
		// … nor its parent
		assert_noop!(
			Metarium::node_added_to_channel_actant_set(RuntimeOrigin::signed(PARANN_ADMIN), padimai, MEMBER),
			Error::<Test>::CallForbidden
		);
		// a sibling root channel is out of padimai's reach
		let other = root_channel();
		assert_noop!(
			Metarium::node_added_to_channel_listener_set(RuntimeOrigin::signed(PADIMAI_ADMIN), other, MEMBER),
			Error::<Test>::CallForbidden
		);
		// a stranger governs nothing
		assert!(!Metarium::is_namespace_governor(&STRANGER, parann));
	});
}

#[test]
fn a_namespaces_admins_manage_its_members_but_not_its_admins() {
	new_test_ext().execute_with(|| {
		let (_padimai, parann, book) = tree();
		// parann's admin seats a member ON the parann namespace channel (listeners = members)
		assert_ok!(Metarium::node_added_to_channel_listener_set(
			RuntimeOrigin::signed(PARANN_ADMIN),
			parann,
			MEMBER
		));
		assert_ok!(Metarium::node_removed_from_channel_listener_set(
			RuntimeOrigin::signed(PARANN_ADMIN),
			parann,
			MEMBER
		));
		// but cannot make anyone an admin of parann
		assert_noop!(
			Metarium::node_added_to_channel_actant_set(RuntimeOrigin::signed(PARANN_ADMIN), parann, MEMBER),
			Error::<Test>::CallForbidden
		);
		// and a plain book's actants gain nothing from the members rule: the book is not a namespace
		assert_ok!(Metarium::node_added_to_channel_actant_set(
			RuntimeOrigin::signed(PARANN_ADMIN),
			book,
			STRANGER
		));
		assert_noop!(
			Metarium::node_added_to_channel_listener_set(RuntimeOrigin::signed(STRANGER), book, MEMBER),
			Error::<Test>::CallForbidden
		);
	});
}

#[test]
fn removing_an_admin_removes_their_reach() {
	new_test_ext().execute_with(|| {
		let (padimai, _parann, book) = tree();
		assert_ok!(Metarium::node_removed_from_channel_actant_set(
			RuntimeOrigin::signed(CONF),
			padimai,
			PADIMAI_ADMIN
		));
		assert!(!Metarium::is_namespace_governor(&PADIMAI_ADMIN, book));
		assert_noop!(
			Metarium::node_added_to_channel_listener_set(RuntimeOrigin::signed(PADIMAI_ADMIN), book, MEMBER),
			Error::<Test>::CallForbidden
		);
	});
}

#[test]
fn an_archived_namespace_confers_no_governance() {
	new_test_ext().execute_with(|| {
		let (padimai, _parann, book) = tree();
		assert_ok!(Metarium::channel_archived(RuntimeOrigin::signed(CUSTODIAN), padimai));
		assert!(!Metarium::is_namespace_governor(&PADIMAI_ADMIN, book));
		// and nothing new can be placed under it
		assert_noop!(
			Metarium::channel_added_under(RuntimeOrigin::signed(CUSTODIAN), padimai, CONF),
			Error::<Test>::ParentArchived
		);
	});
}

#[test]
fn creation_and_placement_need_the_right_to_place() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, _book) = tree();
		assert_noop!(
			Metarium::channel_added_under(RuntimeOrigin::signed(STRANGER), parann, CONF),
			Error::<Test>::CallForbidden
		);
		assert_noop!(
			Metarium::channel_added_under(RuntimeOrigin::signed(NON_SCRIBE), parann, CONF),
			Error::<Test>::CallForbidden
		);
		assert_noop!(
			Metarium::channel_added_under(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, NON_SCRIBE),
			Error::<Test>::InvalidNode
		);
		// the configurator of a root channel can place it only where it may place: STRANGER configures
		// `loose` but holds nothing in padimai
		assert_ok!(Metarium::channel_added(RuntimeOrigin::signed(CUSTODIAN), STRANGER));
		let loose = crate::TotalChannels::<Test>::get().unwrap();
		events();
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(STRANGER), loose, Some(padimai)),
			Error::<Test>::CallForbidden
		);
		// the padimai admin can't move a root channel it does not govern
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), loose, Some(padimai)),
			Error::<Test>::CallForbidden
		);
		// the chain's custodian can
		assert_ok!(Metarium::channel_parent_set(RuntimeOrigin::signed(CUSTODIAN), loose, Some(padimai)));
		assert_eq!(events(), vec![Event::ChannelParentSet(loose, Some(padimai))]);
		assert_eq!(NamespaceChildCount::<Test>::get(padimai), 2);
	});
}

#[test]
fn a_configurator_cannot_slip_out_of_its_namespace() {
	new_test_ext().execute_with(|| {
		let (_padimai, parann, book) = tree();
		// CONF configures the book but governs nothing: it may not take the book back to the root
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(CONF), book, None),
			Error::<Test>::CallForbidden
		);
		// a governor may
		assert_ok!(Metarium::channel_parent_set(RuntimeOrigin::signed(PARANN_ADMIN), book, None));
		assert_eq!(ChannelParent::<Test>::get(book), None);
		assert_eq!(NamespaceChildCount::<Test>::get(parann), 0);
	});
}

#[test]
fn moves_refuse_cycles_non_namespaces_and_no_ops() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, book) = tree();
		// padimai under its own child
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(CUSTODIAN), padimai, Some(parann)),
			Error::<Test>::NamespaceCycle
		);
		// under itself
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, Some(parann)),
			Error::<Test>::NamespaceCycle
		);
		// under a plain book
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, Some(book)),
			Error::<Test>::ParentNotANamespace
		);
		// to where it already is
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, Some(padimai)),
			Error::<Test>::NamespaceStateUnchanged
		);
		// under a channel that does not exist
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, Some(999)),
			Error::<Test>::ChannelNotFound
		);
	});
}

#[test]
fn depth_is_bounded() {
	new_test_ext().execute_with(|| {
		let (_padimai, parann, _book) = tree();
		// padimai is depth 0 and parann depth 1; chain namespaces down to the deepest allowed parent
		let mut parent = parann;
		for _ in 2..MAX_NAMESPACE_DEPTH {
			assert_ok!(Metarium::channel_added_under(RuntimeOrigin::signed(PADIMAI_ADMIN), parent, CONF));
			let child = crate::TotalChannels::<Test>::get().unwrap();
			assert_ok!(Metarium::channel_namespace_marked(RuntimeOrigin::signed(PADIMAI_ADMIN), child, true));
			parent = child;
		}
		// `parent` now has MAX_NAMESPACE_DEPTH - 1 ancestors: one more level is allowed …
		assert_ok!(Metarium::channel_added_under(RuntimeOrigin::signed(PADIMAI_ADMIN), parent, CONF));
		let deepest = crate::TotalChannels::<Test>::get().unwrap();
		assert_ok!(Metarium::channel_namespace_marked(RuntimeOrigin::signed(PADIMAI_ADMIN), deepest, true));
		// … and the admin of the top still governs the deepest channel …
		assert!(Metarium::is_namespace_governor(&PADIMAI_ADMIN, deepest));
		// … but nothing goes below it
		assert_noop!(
			Metarium::channel_added_under(RuntimeOrigin::signed(PADIMAI_ADMIN), deepest, CONF),
			Error::<Test>::NamespaceTooDeep
		);
	});
}

#[test]
fn a_namespace_with_children_cannot_be_unmarked() {
	new_test_ext().execute_with(|| {
		let (padimai, parann, book) = tree();
		assert_noop!(
			Metarium::channel_namespace_marked(RuntimeOrigin::signed(CUSTODIAN), parann, false),
			Error::<Test>::NamespaceHasChildren
		);
		// parann's admin may not place into padimai (it holds nothing there); padimai's admin may
		assert_noop!(
			Metarium::channel_parent_set(RuntimeOrigin::signed(PARANN_ADMIN), book, Some(padimai)),
			Error::<Test>::CallForbidden
		);
		assert_ok!(Metarium::channel_parent_set(RuntimeOrigin::signed(PADIMAI_ADMIN), book, Some(padimai)));
		assert_ok!(Metarium::channel_namespace_marked(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, false));
		assert!(!NamespaceChannels::<Test>::get(parann));
		assert_noop!(
			Metarium::channel_namespace_marked(RuntimeOrigin::signed(STRANGER), padimai, false),
			Error::<Test>::CallForbidden
		);
	});
}

#[test]
fn sealing_is_a_governance_act_and_leaves_governance_intact() {
	new_test_ext().execute_with(|| {
		let (_padimai, parann, book) = tree();
		assert_noop!(
			Metarium::channel_sealed_set(RuntimeOrigin::signed(CONF), parann, true),
			Error::<Test>::CallForbidden
		);
		assert_ok!(Metarium::channel_sealed_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, true));
		assert!(ChannelSealed::<Test>::get(parann));
		assert_eq!(events(), vec![Event::ChannelSealedSet(parann, true)]);
		assert_noop!(
			Metarium::channel_sealed_set(RuntimeOrigin::signed(PADIMAI_ADMIN), parann, true),
			Error::<Test>::NamespaceStateUnchanged
		);
		// governance still flows through a sealed namespace
		assert!(Metarium::is_namespace_governor(&PADIMAI_ADMIN, book));
		assert_ok!(Metarium::channel_sealed_set(RuntimeOrigin::signed(CUSTODIAN), parann, false));
		assert!(!ChannelSealed::<Test>::get(parann));
	});
}

#[test]
fn channels_outside_any_namespace_behave_exactly_as_before() {
	new_test_ext().execute_with(|| {
		let (_p, _q, _b) = tree();
		let plain = root_channel();
		assert_eq!(ChannelParent::<Test>::get(plain), None);
		// the configurator still manages seats; nobody else does
		assert_ok!(Metarium::node_added_to_channel_actant_set(RuntimeOrigin::signed(CONF), plain, MEMBER));
		assert_noop!(
			Metarium::node_added_to_channel_listener_set(RuntimeOrigin::signed(PADIMAI_ADMIN), plain, MEMBER),
			Error::<Test>::CallForbidden
		);
		// and the configurator update stays the custodian's
		assert_noop!(
			Metarium::channel_configurator_updated(RuntimeOrigin::signed(CONF), plain, STRANGER),
			Error::<Test>::CallForbidden
		);
		assert_ok!(Metarium::channel_configurator_updated(RuntimeOrigin::signed(CUSTODIAN), plain, STRANGER));
	});
}
