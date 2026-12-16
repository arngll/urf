// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

const OURS: Names = Names { number: Number(0x0102), owner: Number(3) };

fn minter() -> Minter {
    Minter::new(Instance([7; 16]), Key::fixed(9))
}

fn altered(descriptor: &impl AsRef<[u8]>, at: usize) -> Bytes {
    let mut bytes = descriptor.as_ref().to_vec();
    bytes[at] ^= 1;
    Bytes::from(bytes)
}

#[test]
fn a_descriptor_names_its_instance_kind_protocol_number_and_owner() {
    let circuit: Circuit<Rose> = minter().name(OURS);
    let bytes = circuit.as_ref();
    assert_eq!(bytes.len(), 50);
    assert_eq!(&bytes[..16], &[7; 16]);
    assert_eq!(&bytes[16..18], &[5, 3]);
    assert_eq!(&bytes[18..26], &[0, 0, 0, 0, 0, 0, 1, 2]);
    assert_eq!(&bytes[26..34], &[0, 0, 0, 0, 0, 0, 0, 3]);
    assert_eq!(minter().named(&circuit), Ok(OURS));
}

#[test]
fn a_descriptor_of_one_kind_or_protocol_is_unknown_as_another() {
    let circuit: Circuit<Ax25> = minter().name(OURS);
    let bytes = Bytes::copy_from_slice(circuit.as_ref());
    assert_eq!(
        minter().named(&Ringing::<Ax25>::new(bytes.clone())),
        Err(Refused::UnknownDescriptor)
    );
    assert_eq!(
        minter().named(&Circuit::<Rose>::new(bytes.clone())),
        Err(Refused::UnknownDescriptor)
    );
    assert_eq!(
        minter().client_named(&Client::new(bytes).unwrap()),
        Err(Refused::UnknownDescriptor)
    );
}

#[test]
fn an_earlier_instance_is_told_before_anything_else_is_checked() {
    let earlier = Minter::new(Instance([8; 16]), Key::fixed(1));
    let circuit: Circuit<Ax25> = earlier.name(OURS);
    let bytes = Bytes::copy_from_slice(circuit.as_ref());
    assert_eq!(minter().named(&circuit), Err(Refused::StaleInstance));
    assert_eq!(minter().named(&Endpoint::<Arngll>::new(bytes)), Err(Refused::StaleInstance));
}

#[test]
fn an_earlier_instances_descriptor_is_stale_whatever_its_length() {
    let named = |length| {
        let client = Client::new(Bytes::from(vec![8; length])).unwrap();
        minter().client_named(&client)
    };
    assert_eq!([16, 40, 64].map(named), [Err(Refused::StaleInstance); 3]);
    assert_eq!(named(15), Err(Refused::UnknownDescriptor), "too short to name an instance");
    let ours = Client::new(Bytes::from(vec![7; 40])).unwrap();
    assert_eq!(minter().client_named(&ours), Err(Refused::UnknownDescriptor));
}

#[test]
fn a_descriptor_made_with_another_key_is_unknown() {
    let forger = Minter::new(Instance([7; 16]), Key::fixed(1));
    let dialed: Dialed<Netrom> = forger.name(OURS);
    assert_eq!(minter().named(&dialed), Err(Refused::UnknownDescriptor));
}

#[test]
fn a_client_descriptor_names_the_client() {
    let client = minter().client(Number(5));
    assert_eq!(minter().client_named(&client), Ok(Number(5)));
}

#[test]
fn every_byte_after_the_instance_is_covered_by_the_mac() {
    let circuit: Circuit<Ax25> = minter().name(OURS);
    for at in 16..50 {
        let altered = Circuit::<Ax25>::new(altered(&circuit, at));
        assert_eq!(minter().named(&altered), Err(Refused::UnknownDescriptor), "byte {at}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_descriptor_reads_as_what_it_was_made_for(number in any::<u64>(), owner in any::<u64>()) {
        let names = Names { number: Number(number), owner: Number(owner) };
        let endpoint: Endpoint<Netrom> = minter().name(names);
        prop_assert_eq!(minter().named(&endpoint), Ok(names));
    }

    #[test]
    fn bytes_nobody_made_name_nothing(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        let made_up = Circuit::<Ax25>::new(Bytes::from(bytes));
        prop_assert!(minter().named(&made_up).is_err());
    }
}
