# Configuration reference

`usrv` reads `usrv.kdl` and `noded` reads `noded.kdl`, or the path
given on the command line.  Both files use the same schema; each
binary refuses the sections it does not run.  `usrv --check` and
`noded --check` read a file, report every error in it, and otherwise
print what would run.

**Presence means enabled.**  A service runs when its section is
present in the file; leaving the section out turns it off.  The two
exceptions are `isp` and `upnp`, which also need `enabled #true`.

## A daemon's config

```kdl usrv
identity {
    node_id "N7LEM"
    node_alias "LEM"
}
engine {
    address "http://127.0.0.1:9100"
}
telemetry {
    log_filter "info"
}
tnc_emu_port {
    mode "TNC2"
    pty_path "/dev/tnc0"
    streams 4
    callsign "N7LEM-7"
}
```

## A node's config

```kdl noded
identity {
    node_id "N7LEM"
    node_alias "LEM"
}
engine {
    address "http://127.0.0.1:9100"
}
security {
    sysop_password "hunter2"
}
tls {
    auto_cert #true
}
services {
    telnet { tcp "127.0.0.1" 8010 }
    ssh { tcp "*" 8022 }
    http { tcp "*" 8080 }
    finger { tcp "127.0.0.1" 79 }
    mail {
        address {
            ax25 "N7LEM-1"
            netrom "LEMBBS" quality=200
        }
        smtp { tcp "127.0.0.1" 2525 }
        pop3 { tcp "127.0.0.1" 1110 }
        ftp { tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address { ax25 "N7LEM-3" } }
    }
    chat {
        address {
            ax25 "N7LEM-2"
            netrom "LEMCHT" quality=255
        }
        welcome "Welcome to LEM chat"
    }
    relay { tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address { ax25 "N7LEM-4" }
    }
}
mail {
    data_dir "/var/lib/noded/mail"
    sysop_calls { - "N7LEM" }
    forward_remote {
        id "VK2DOT"
        fwd_interval 600
        ax25 port=1
        abtp password="s3cret" call="VK2DOT-3"
    }
    forward_remote {
        id "W1AW"
        to_calls { - "W1AW" }
    }
}
aprs {
    id "N7LEM-9"
    is_passcode 12345
    lat 47.6
    lon -122.3
}
```
