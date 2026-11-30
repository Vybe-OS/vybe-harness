use std::sync::mpsc::{self, Receiver, Sender};

use crate::core::{
    api::{self, ChatTurn},
    tools::EditProposal,
};

pub(crate) enum ResponseEvent {
    Text(String),
    Activity(String),
    ApprovalRequested(EditProposal, Sender<bool>),
    Finished(Result<(), String>),
}

pub(crate) fn start_response(history: Vec<ChatTurn>) -> Receiver<ResponseEvent> {
    let (sender, receiver) = mpsc::channel();

    std::thread::spawn(move || {
        let text_sender = sender.clone();
        let activity_sender = sender.clone();
        let approval_sender = sender.clone();
        let result: anyhow::Result<String> = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime.block_on(api::ask_agent(
                &history,
                |text| {
                    let _ = text_sender.send(ResponseEvent::Text(text.to_owned()));
                },
                |activity| {
                    let _ = activity_sender.send(ResponseEvent::Activity(activity.to_owned()));
                },
                |proposal| {
                    let (reply_sender, reply_receiver) = mpsc::channel();
                    approval_sender
                        .send(ResponseEvent::ApprovalRequested(proposal, reply_sender))
                        .map_err(|_| anyhow::anyhow!("could not request edit approval"))?;
                    reply_receiver
                        .recv()
                        .map_err(|_| anyhow::anyhow!("edit approval was interrupted"))
                },
            )),
            Err(error) => Err(error.into()),
        };

        let event = match result {
            Ok(_) => ResponseEvent::Finished(Ok(())),
            Err(error) => ResponseEvent::Finished(Err(error.to_string())),
        };
        let _ = sender.send(event);
    });

    receiver
}
