use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        pub struct $name(pub Uuid);

        impl $name {
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

id_type!(ProjectId);
id_type!(TaskId);
id_type!(CardId);
id_type!(AgentSessionId);
id_type!(InboxMessageId);
id_type!(TimerId);
id_type!(ScheduleId);
id_type!(DirectionId);
id_type!(ServiceKeyId);
id_type!(CodeHostId);
id_type!(AttachmentId);
id_type!(HookId);
id_type!(HookMessageId);
id_type!(CheckId);
id_type!(RequestId);
id_type!(DeviceId);
id_type!(ComputerId);
id_type!(TicketWriteId);
id_type!(ReminderId);
