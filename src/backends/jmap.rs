use crate::{
    Config, Error, FlagAction, FlagResult, Mail, MailBackend, MailSummary, Mailbox, ReadMode,
    Result, SearchQuery,
};

pub struct JmapClient {
    _config: Config,
}

impl JmapClient {
    pub fn new(config: Config) -> Self {
        Self { _config: config }
    }
}

impl MailBackend for JmapClient {
    fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        Err(Error::Api("JMAP backend is not implemented yet".to_string()))
    }

    fn list(&self, _mailbox: Option<&str>, _limit: usize, _unread: bool) -> Result<Vec<MailSummary>> {
        Err(Error::Api("JMAP backend is not implemented yet".to_string()))
    }

    fn read(&self, _id: &str, _mode: ReadMode) -> Result<Mail> {
        Err(Error::Api("JMAP backend is not implemented yet".to_string()))
    }

    fn search(&self, _query: &SearchQuery) -> Result<Vec<MailSummary>> {
        Err(Error::Api("JMAP backend is not implemented yet".to_string()))
    }

    fn flag(&self, _action: &FlagAction, _ids: &[String]) -> Result<FlagResult> {
        Err(Error::Api("JMAP backend is not implemented yet".to_string()))
    }
}
