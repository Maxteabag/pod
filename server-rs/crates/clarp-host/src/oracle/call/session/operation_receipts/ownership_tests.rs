use super::*;

#[test]
fn oracle_takeover_requires_the_exact_action_owner_and_request() {
    let opening = Opening {
        owner: "phone",
        contact: "desk",
        thread_id: None,
        connection: "old",
        fresh: false,
        new_id: "thread",
    };
    let mut original = threads::Memory::default();
    original.open(&opening, 10).unwrap();
    let opened = Opened {
        thread_id: "thread",
        owner: "phone",
        connection: "old",
    };
    // Two actions at the same revision and time even have the same text.
    // Only the second action was still outstanding on this connection.
    let tool = "delegate_to_agent";
    let args = json!({"agent":"worker","request":"Report."});
    let mut ids = Vec::new();
    let mut state = json!({"call_active_ms":10, "call_work":[], "revision":2});
    for index in 0..2 {
        let row = original
            .admission(opened, (2, index), (tool, &args), 10)
            .unwrap();
        ids.push(threads::operation_id(opened.owner, &row.call_id, false));
        if index == 1 {
            threads::PendingOperation::launched(tool, &row.call_id, &args)
                .unwrap()
                .remember(&mut state);
        }
    }
    original.save(opened, &state, 10).unwrap();
    let successor = Opening {
        connection: "new",
        ..opening
    };
    let next = Opened {
        connection: "new",
        ..opened
    };
    for (owner, request, status, expected) in [
        ("phone", "Report.", Status::Accepted, true),
        ("phone", "Report.", Status::Queued, true),
        ("other", "Report.", Status::Queued, false),
        ("phone", "Different request.", Status::Accepted, false),
        ("phone", "Report.", Status::Failed, false),
        ("phone", "Report.", Status::Cancelled, false),
    ] {
        let mut memory = original.clone();
        let mut book = Book::default();
        for (index, id) in ids.iter().enumerate() {
            let work = Work {
                delegation_id: id,
                session: "worker",
                request: if index == 0 { "Report." } else { request },
                owner: if index == 0 { "phone" } else { owner },
            };
            let agent = Agent {
                agent_id: "worker",
                janitor: false,
            };
            book.take(&work, Some(agent), false, 10).unwrap();
            if index == 1 && status == Status::Failed {
                book.fail(id, "Refused before admission", 10);
            } else {
                book.dispatched(id, "", status == Status::Queued, 10);
                if index == 1 && status == Status::Cancelled {
                    book.called_off(std::slice::from_ref(id), 10);
                }
            }
        }
        // A receipt write can precede the thread checkpoint. Reopening
        // must keep that first receipt and still recover its ownership.
        let prior = (expected && status == Status::Queued).then(|| {
            let receipt = json!({"operation_id":ids[1], "status":"queued", "session":"worker"});
            let principal = |_: &str| Some(opened.owner.to_owned());
            memory
                .finish(opened, (2, 1), &receipt, &principal, 11)
                .unwrap();
            python::canonical(&receipt)
        });
        memory.open(&successor, 20).unwrap();
        assert!(memory.reconcile(opened, book.rows(), 20).is_err());
        memory.reconcile(next, book.rows(), 20).unwrap();
        if prior.is_some() {
            assert_eq!(memory.begun()[1].result_json, prior);
        }
        let state = memory.load(next).unwrap();
        assert_eq!(state["call_active_ms"], 10);
        assert_eq!(
            state["call_work"],
            json!(expected.then_some(&ids[1]).as_slice())
        );
        assert!(state.get("pending_operation").is_none());
        assert!(memory.begun()[0].completed);
        assert_eq!(
            memory.linked().len(),
            1 + usize::from(owner == "phone" && request == "Report.")
        );
        memory.reconcile(next, book.rows(), 21).unwrap();
        assert_eq!(memory.load(next).unwrap(), state);
    }
}
