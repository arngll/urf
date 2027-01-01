// SPDX-License-Identifier: ISC

use bytes::Bytes;

use super::*;

#[tokio::test]
async fn what_the_kernel_sends_is_read_and_what_is_written_reaches_the_kernel() {
    let (device, kernel) = Memory::new();
    kernel.sends(Bytes::from_static(b"to the air"));
    assert_eq!(device.read().await.unwrap(), Bytes::from_static(b"to the air"));
    device.write(b"from the air").await.unwrap();
    assert_eq!(kernel.received(), vec![Bytes::from_static(b"from the air")]);
}

#[test]
fn the_carrier_and_mtu_set_are_what_the_kernel_sees() {
    let (device, kernel) = Memory::new();
    device.set_mtu(Mtu::new(256).unwrap()).unwrap();
    device.set_carrier(false).unwrap();
    assert_eq!((kernel.mtu(), kernel.carrier()), (Some(256), Some(false)));
}

#[test]
fn an_mtu_below_the_kernels_least_is_no_mtu() {
    assert_eq!(Mtu::new(67), None);
    assert_eq!(Mtu::new(68).map(Mtu::get), Some(68));
}
