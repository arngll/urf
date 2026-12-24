// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::with_card;

    fn number(id: &str) -> Option<i32> {
        match id {
            "Device" => Some(1),
            _ => None,
        }
    }

    fn id(number: &str) -> Option<&'static str> {
        match number {
            "1" => Some("Device"),
            _ => None,
        }
    }

    #[test]
    fn a_plughw_device_named_by_card_id_is_named_by_card_number() {
        assert_eq!(with_card("plughw:CARD=Device,DEV=0", number), "plughw:CARD=1,DEV=0");
    }

    #[test]
    fn a_hw_device_named_by_card_id_is_named_by_card_number() {
        assert_eq!(with_card("hw:CARD=Device,DEV=3", number), "hw:CARD=1,DEV=3");
    }

    #[test]
    fn the_short_form_stays_short() {
        assert_eq!(with_card("plughw:Device,0", number), "plughw:1,0");
    }

    #[test]
    fn a_name_without_a_device_number_stays_without_one() {
        assert_eq!(with_card("hw:Device", number), "hw:1");
        assert_eq!(with_card("hw:CARD=Device", number), "hw:CARD=1");
    }

    #[test]
    fn a_card_named_by_number_is_unchanged() {
        assert_eq!(with_card("plughw:CARD=1,DEV=0", number), "plughw:CARD=1,DEV=0");
        assert_eq!(with_card("hw:1,0", number), "hw:1,0");
    }

    #[test]
    fn a_card_that_the_lookup_does_not_know_is_unchanged() {
        assert_eq!(with_card("plughw:CARD=Other,DEV=0", number), "plughw:CARD=Other,DEV=0");
        assert_eq!(with_card("plughw:Other,0", number), "plughw:Other,0");
    }

    #[test]
    fn a_name_with_no_card_is_unchanged() {
        assert_eq!(with_card("default", number), "default");
        assert_eq!(with_card("null", number), "null");
        assert_eq!(with_card("Device", number), "Device");
    }

    #[test]
    fn a_device_that_cpal_lists_by_card_id_is_unchanged() {
        assert_eq!(with_card("front:CARD=Device,DEV=0", number), "front:CARD=Device,DEV=0");
        assert_eq!(with_card("sysdefault:CARD=Device", number), "sysdefault:CARD=Device");
    }

    #[test]
    fn a_listed_card_number_is_replaced_by_the_card_id() {
        assert_eq!(with_card("hw:CARD=1,DEV=0", id), "hw:CARD=Device,DEV=0");
        assert_eq!(with_card("plughw:CARD=1,DEV=3", id), "plughw:CARD=Device,DEV=3");
    }
}
