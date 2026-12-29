// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Definitions;
    use crate::node::text_ui::Response;
    use crate::session::mode::Next;
    use crate::test_util::test_state;
    use std::sync::Arc;
    use urf::rose;
    use urf::station::testing::id;
    use urf::transport::Called;

    fn handles(config: urf_config::Config) -> NetworkHandles {
        NetworkHandles {
            packet: Arc::new(urf::packetd::testing::Double::offering().protocol()),
            config: Arc::new(config),
        }
    }

    async fn ask(line: &str) -> Vec<Response> {
        ask_with(urf_config::testing::config(), line).await
    }

    async fn ask_with(config: urf_config::Config, line: &str) -> Vec<Response> {
        let mut stack = CommandStack::new(vec![
            Box::new(DefinitionsParser::<Ax25Commands>::new(
                ax25_definitions().clone(),
                handles(config.clone()),
            )),
            Box::new(DefinitionsParser::<NetromCommands>::new(
                netrom_definitions().clone(),
                handles(config.clone()),
            )),
            Box::new(DefinitionsParser::<RoseCommands>::new(
                rose_definitions().clone(),
                handles(config),
            )),
        ]);
        stack.dispatch(line, &mut test_state()).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.into())]
    }

    fn calls(text: &str, called: Called) -> Vec<Response> {
        vec![Response::Output(text.into()), Response::Transition(Next::Call(called))]
    }

    #[test]
    fn the_ax25_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(AX25).unwrap();
        assert_eq!(defs.binds(), Some("Ax25Commands"));
        assert_eq!(defs.aligned_with(Ax25Commands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["AC"]);
    }

    #[test]
    fn the_netrom_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(NETROM).unwrap();
        assert_eq!(defs.binds(), Some("NetromCommands"));
        assert_eq!(defs.aligned_with(NetromCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["NC"]);
    }

    #[test]
    fn the_rose_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(ROSE).unwrap();
        assert_eq!(defs.binds(), Some("RoseCommands"));
        assert_eq!(defs.aligned_with(RoseCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["RC"]);
    }

    #[tokio::test]
    async fn ac_places_the_ax25_call_it_is_given() {
        assert_eq!(
            ask("AC 2 W1AW VIA RELAY").await,
            calls(
                "Connecting to W1AW on port vhf1 via RELAY...\n",
                Called::Ax25 {
                    port: Some("vhf1".parse().unwrap()),
                    dst: id("W1AW"),
                    via: vec![id("RELAY")],
                }
            )
        );
    }

    #[tokio::test]
    async fn ac_with_no_port_leaves_the_route_to_packetd() {
        assert_eq!(
            ask("ac w1aw").await,
            calls(
                "Connecting to W1AW...\n",
                Called::Ax25 { port: None, dst: id("W1AW"), via: Vec::new() }
            )
        );
    }

    #[tokio::test]
    async fn ac_refuses_what_it_cannot_call() {
        assert_eq!(ask("AC").await, said("*** Usage: AC [port] address [VIA digi,...]\n"));
        assert_eq!(ask("AC 9 W1AW").await, said("*** AC: there is no port 9\n"));
        assert_eq!(ask("AC 70000 W1AW").await, said("*** AC: 70000 is not a port (1-65535)\n"));
    }

    #[tokio::test]
    async fn nc_opens_a_netrom_circuit_to_an_alias_or_an_address() {
        assert_eq!(
            ask("NC kznode").await,
            calls("Connecting to KZNODE...\n", Called::Netrom { dst: id("KZNODE") })
        );
        assert_eq!(
            ask("NC W1BKW-15").await,
            calls("Connecting to W1BKW-15...\n", Called::Netrom { dst: id("W1BKW-15") })
        );
    }

    #[tokio::test]
    async fn nc_to_an_address_that_this_station_answers_goes_over_the_loopback() {
        let mut config = urf_config::testing::config();
        config.netrom =
            Some(urf::packet::identity::Netrom { id: id("N7LEM-3"), routes: Vec::new() });
        assert_eq!(
            ask_with(config, "NC N7LEM").await,
            calls(
                "Connecting to N7LEM...\n",
                Called::Ax25 { port: None, dst: id("N7LEM"), via: Vec::new() }
            )
        );
    }

    #[tokio::test]
    async fn nc_takes_a_node_and_no_port() {
        assert_eq!(ask("NC").await, said("*** Usage: NC node\n"));
        assert_eq!(ask("NC 2 W1AW").await, said("*** Usage: NC node\n"));
        assert_eq!(ask("NC V!").await, said("*** NC: node takes a station ID, not \"V!\"\n"));
    }

    #[tokio::test]
    async fn rc_calls_an_x121_address_with_a_station_or_without() {
        let dst = "3100617401".parse::<rose::Address>().unwrap();
        assert_eq!(
            ask("RC 3100617401 KZ2X-1").await,
            calls(
                "Connecting to KZ2X-1 at 3100617401...\n",
                Called::Rose { dst, called: Some(id("KZ2X-1")) }
            )
        );
        assert_eq!(
            ask("RC 3100-617401").await,
            calls("Connecting to 3100617401...\n", Called::Rose { dst, called: None })
        );
    }

    #[tokio::test]
    async fn rc_refuses_what_is_not_an_x121_address() {
        assert_eq!(ask("RC").await, said("*** Usage: RC address [station]\n"));
        assert_eq!(
            ask("RC 3100617401 KZ2X-1 W1AW").await,
            said("*** Usage: RC address [station]\n")
        );
        assert_eq!(
            ask("RC 20436").await,
            said("*** RC: 20436 is not an X.121 address (10 digits)\n")
        );
        assert_eq!(
            ask("RC W1AW").await,
            said("*** RC: W1AW is not an X.121 address (10 digits)\n")
        );
    }
}
