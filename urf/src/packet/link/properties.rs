// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use prost::Message;

fn magnitude(max: f64) -> impl Strategy<Value = f64> {
    prop_oneof![Just(-0.0), Just(0.0), Just(max), (0..=max.to_bits()).prop_map(f64::from_bits),]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn loss_and_occupancy_come_back(
        loss in prop::option::of(magnitude(f64::MAX).prop_map(Loss)),
        occupancy in prop::option::of(magnitude(1.0).prop_map(Occupancy)),
    ) {
        let port = Port {
            name: "vhf".parse().unwrap(), offers: Offers::Wire, bit_rate: 1200,
            largest_frame: 330, largest_arngll_packet: NonZeroU16::MIN, paclen: NonZeroU16::MIN,
            arngll_protocol: None, loss, occupancy, effective_packet_size: None,
        };
        let bytes = v1::Port::from(port.clone()).encode_to_vec();
        let wire = v1::Port::decode(bytes.as_slice()).unwrap();
        prop_assert_eq!(Port::try_from(wire).ok(), Some(port));
    }

    #[test]
    fn any_bits_are_a_measurement_or_are_refused(bits in any::<u64>(), bytes in any::<Vec<u8>>()) {
        if let Ok(wire) = v1::Port::decode(bytes.as_slice()) {
            let _ = Port::try_from(wire);
        }
        let value = f64::from_bits(bits);
        prop_assert_eq!(Loss::parse("loss", value).is_ok(), (0.0..=f64::MAX).contains(&value));
        prop_assert_eq!(Occupancy::parse("occupancy", value).is_ok(), (0.0..=1.0).contains(&value));
    }
}
