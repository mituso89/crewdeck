macro_rules! core_calls {
    ($($name:ident($($input:ident: $kind:ty)?) -> $answer:ident($value:ty) = $command:expr;)*) => {$(
        async fn $name(
            state: &crewdeck_app::AppState,
            $($input: $kind,)?
        ) -> Result<$value, crewdeck_types::CommandError> {
            match state.core.answer($command).await? {
                crewdeck_types::CoreAnswer::$answer(value) => Ok(value),
                _ => panic!("the core answered with something else"),
            }
        }
    )*};
}

pub(crate) use core_calls;
