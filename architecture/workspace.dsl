workspace "Rollup observability" "A new SVM rollup for SOL transfers, settled on a local chain, with eBPF measurements that show where each transaction's time goes." {
    !identifiers hierarchical

    configuration {
        scope softwaresystem
    }

    model {
        properties {
            "structurizr.inspection.model.softwaresystem.documentation" "ignore"
            "structurizr.inspection.model.softwaresystem.decisions" "ignore"
            "structurizr.inspection.model.relationship.technology" "warning"
        }

        holder = person "Wallet holder" "Locks SOL into the rollup, pays other joined wallets, checks payments, and leaves with the final balance."
        operator = person "Rollup operator" "Sets up settlement once, starts normal-load measurement runs and reads their results. Holds the sequencer key and the fee-payer key."

        surfpool = softwareSystem "Surfpool" "The local chain. Runs the settlement program, holds the locked SOL and confirms or refuses each settlement transaction. Not ours: used as it is." "External"
        profiler = softwareSystem "Firefox Profiler" "Opens a run's trace and draws one timeline per thread. Not ours: used as it is." "External"

        system = softwareSystem "Rollup observability" "Executes SOL transfers between joined wallets, settles each wallet on the local chain when it leaves, and measures every part of a transaction's path." {

            client = container "Wallet client" "Command-line tool. Joins, pays, checks and leaves for one wallet. Its run mode plays the normal-load scenario: 10 wallets join, 1,200 transfers at 20 per second, all leave. Owns the scenario settings." "Rust command-line tool; reqwest 0.12, wincode 0.6"

            rollup = container "Rollup" "Executes SOL transfers between joined wallets, one at a time, and settles a wallet when it leaves. Owns the rollup balances and receipts." "Rust 1.100.1; Agave SVM crates 4.4.1; axum 0.8, tokio 1" {
                api = component "HTTP API" "Entry for every wallet action: submit a transfer, look up a payment or a balance, leave." "Rust module, HTTP handlers"
                sequencer = component "Sequencer" "Takes one transfer through decode, validate, execute and commit. Refuses transfers from or to wallets that have not joined. Calls an empty marker function at the start and end of each step, with the transaction's signature, for the probes." "Rust module, SVM execution"
                state = component "State" "Rollup balances of joined wallets and the receipt of every executed or failed transfer. Lost on restart." "In-memory map" "Data"
                settler = component "Settler" "On a leave request: sends exit with the final balance, signed by the sequencer key, and removes the wallet only after the chain confirms." "Rust module, Solana RPC client"
            }

            program = container "Settlement program" "Holds the rules for locked SOL: one setup, wallets join by locking SOL, only the sequencer key pays out." "Rust, Anchor 1.2.2" {
                group "Instructions" {
                    operatorIx = component "Operator instructions" "initialize: once, stores the sequencer key. exit: pays a wallet's final balance from the treasury; only the sequencer key may sign, and only if the treasury has enough." "Instructions"
                    walletIx = component "Wallet instructions" "commit: the wallet signs, moves its SOL above the rent reserve into the treasury, and stays at the same address." "Instructions"
                }
                group "Accounts" {
                    config = component "Config" "One per program: the sequencer key." "PDA" "Data"
                    treasury = component "Treasury" "One per program: all locked SOL, plus rollup fees." "PDA" "Data"
                    commitment = component "Commitment" "One per joined wallet: proves it joined. Closed when it leaves." "PDA" "Data"
                }
            }

            probes = container "eBPF probes" "Observe only, never change traffic. Count incoming packets and bytes on loopback; time the kernel queue (sock_def_readable to tcp_recvmsg, cleared on tcp_close), off-CPU and run-queue waits; count TCP retransmits; time each rollup step and each settlement call from the marker functions." "eBPF: TC classifier, tracepoints, kprobes, uprobes; aya-ebpf 0.3.0, bpf-linker 0.13"
            events = container "Event buffer" "Timed events from the probes on their way to user space. Lost events are counted, never blocking." "BPF ring buffer" "Queue"
            counters = container "Counters" "Packet, byte, drop and retransmit totals per run." "BPF maps" "Data"

            collector = container "Collector" "Loads and attaches the probes for one run, reads events and counters, matches them to transactions by signature and thread, and writes the run's results. Runs as its own privileged process." "Rust 1.100.1; aya 0.16.0, tokio 1"

            results = container "Run results" "One folder per run: trace.json (Chrome Trace Event Format) and summary.json (the seven metrics, p50/p90/p99, settings, versions, complete or incomplete)." "Files" "Data"
        }

        kernel = softwareSystem "Linux kernel" "Network stack, TCP and scheduler of the Lima VM; the probes attach to it. Not ours: used as it is." "External"

        // Summary arrows between containers
        holder -> system.client "Joins, pays, checks, leaves" "Command line"
        operator -> system.client "Starts a measurement run" "Command line"
        operator -> system.collector "Starts and stops measurement for a run" "Command line"
        operator -> profiler "Opens trace.json" "Browser, local file"
        system.client -> system.rollup "Submits transfers, lookups and leave requests" "JSON over HTTP"
        system.client -> surfpool "Sends commit transactions to join" "Solana transaction, JSON-RPC over HTTP"
        system.rollup -> surfpool "Sends exit transactions to settle" "Solana transaction, JSON-RPC over HTTP"
        surfpool -> system.program "Runs settlement instructions" "Solana transaction"
        system.probes -> system.events "Writes timed events" "BPF ring buffer"
        system.probes -> system.counters "Adds to totals" "BPF map update"
        system.events -> system.collector "Delivers events" "epoll on the ring buffer"
        system.counters -> system.collector "Reads totals at the end of a run" "bpf() system call"
        system.collector -> system.probes "Loads and attaches at start" "bpf() system call"
        system.collector -> system.results "Writes trace and summary" "File write"
        profiler -> system.results "Reads trace.json" "Local file"
        system.probes -> system.rollup "Times each step and settlement call at the marker functions" "uprobes"
        system.probes -> kernel "Observes packets, socket queue, scheduler and TCP" "TC, tracepoints, kprobes"
        system.rollup -> kernel "Reads requests and sends replies through" "TCP sockets"

        // Inside the rollup
        system.client -> system.rollup.api "Submits transfers, lookups and leave requests" "JSON over HTTP"
        system.rollup.api -> system.rollup.sequencer "Hands over every request: submit, lookup, join, leave"
        system.rollup.sequencer -> system.rollup.state "Commits new balances and the receipt" "Mutex"
        system.rollup.sequencer -> system.rollup.settler "On a leave request: calls exit and waits for the chain"
        system.rollup.settler -> system.rollup.state "Reads the final balance; removes the wallet after confirmation" "Mutex"
        system.rollup.settler -> surfpool "Sends exit transactions to settle" "Solana transaction, JSON-RPC over HTTP"
        system.probes -> system.rollup.sequencer "Times decode, validate, execute, commit" "uprobes on marker functions"
        system.probes -> system.rollup.settler "Times each settlement round trip" "uprobes on marker functions"

        // Inside the settlement program
        operator -> system.program.operatorIx "Initializes settlement once" "Solana transaction"
        system.rollup.settler -> system.program.operatorIx "Requests exit with the final balance" "Solana transaction"
        system.client -> system.program.walletIx "Commits the wallet's SOL" "Solana transaction"
        system.program.operatorIx -> system.program.config "Stores, then checks, the sequencer key"
        system.program.operatorIx -> system.program.treasury "Pays out the final balance"
        system.program.operatorIx -> system.program.commitment "Closes on exit"
        system.program.walletIx -> system.program.treasury "Moves locked SOL in"
        system.program.walletIx -> system.program.commitment "Opens one per wallet"

        lima = deploymentEnvironment "Lima VM" {
            deploymentNode "Lima VM" "The one machine for every run, on the author's Mac." "Lima, Linux 7.3, aarch64, 4 CPUs, 4 GiB" {
                deploymentNode "Kernel" "Runs the probes inside the Linux kernel." "Linux 7.3" {
                    containerInstance system.probes
                    containerInstance system.events
                    containerInstance system.counters
                }
                deploymentNode "User space" "Ordinary processes; only the collector has rights to load eBPF." "Linux processes" {
                    containerInstance system.client
                    containerInstance system.rollup
                    containerInstance system.collector
                    containerInstance system.results
                }
            }
            deploymentNode "Mac" "Runs the local chain (no arm64 Linux build of Surfpool) and the browser." "macOS" {
                softwareSystemInstance surfpool
                softwareSystemInstance profiler
            }
        }
    }

    views {
        systemContext system "overview" "Two roles use the rollup through one client; it settles on Surfpool, observes the Linux kernel, and its traces open in the Firefox Profiler." {
            include *
            autolayout lr
        }

        container system "containers" "The rollup and settlement do the work; probes, event buffer and collector only watch, and the collector alone writes the run results." {
            include *
            autolayout lr
        }

        component system.rollup "components-rollup" "One transfer goes API, sequencer, state; leaving goes through the settler to Surfpool. Probes attach to sequencer steps and the settler." {
            include *
            autolayout lr
        }

        component system.program "components-settlement" "Two instruction groups, one per role, and the three accounts they change. Only the sequencer key releases locked SOL." {
            include *
            autolayout lr
        }

        dynamic system.rollup "flow-pay" "Pay another wallet: one transfer through the rollup, with every step timed by the probes." {
            system.client -> system.rollup.api "Submits a signed transfer"
            system.rollup.api -> system.rollup.sequencer "Hands it over"
            system.probes -> system.rollup.sequencer "Records decode, validate, execute and commit times by signature"
            system.rollup.sequencer -> system.rollup.state "Commits both balances and the receipt"
            autolayout lr
        }

        dynamic system.rollup "flow-leave" "Leave the rollup: the chain pays first, the rollup forgets the wallet only after confirmation; the round trip is metric 6." {
            system.client -> system.rollup.api "Asks to leave"
            system.rollup.api -> system.rollup.sequencer "Hands over the leave request"
            system.rollup.sequencer -> system.rollup.settler "Reads the final balance and asks the chain to pay"
            system.rollup.settler -> surfpool "Sends exit with the final balance"
            system.probes -> system.rollup.settler "Records the settlement round trip"
            system.rollup.sequencer -> system.rollup.state "Removes the wallet after confirmation"
            autolayout lr
        }

        deployment system lima "deployment" "Rollup, client, probes and collector run in the Lima VM; Surfpool and the browser run on the Mac, reached from the VM at host.lima.internal." {
            include *
            autolayout lr
        }

        styles {
            element "Element" {
                color #ffffff
            }
            element "Person" {
                background #08427b
                shape person
            }
            element "Software System" {
                background #1168bd
            }
            element "Container" {
                background #438dd5
            }
            element "Component" {
                background #85bbf0
                color #000000
            }
            element "External" {
                background #6b6b6b
                color #ffffff
            }
            element "Provided" {
                background #6b6b6b
                color #ffffff
            }
            element "Data" {
                shape cylinder
            }
            element "Queue" {
                shape pipe
            }
            element "Browser" {
                shape webbrowser
            }
            element "Undecided" {
                border dashed
            }
            element "Later" {
                opacity 50
            }
        }
    }
}
