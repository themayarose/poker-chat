use std::error::Error;
use std::rc::Rc;

use windows_reactor::*;

use clipboard_rs::{Clipboard, ClipboardContext};
use local_ip_address;

use crate::components::app;
use crate::extensions::component_context_ext::HasCancelMessage;
use crate::network::server;
use crate::extensions::*;

use crate::helpers::typography::*;
use crate::helpers::error::AppError;
use crate::network::server::SeatInfo;

pub struct HostPage {
    url: String,
}

pub type SeatItem = (SeatInfo, Option<String>);

#[derive(Clone, PartialEq)]
pub struct Input {
    pub server_is_running: bool,
    pub seats: Option<[SeatItem; 9]>,
}

#[derive(Clone)]
pub enum Message {
    ServerUrlChanged(String),
    StartServer,
    StopServer,
    Err(AppError),
    CopyConnString(String),
    NoOp,
}

impl From<Box<dyn Error>> for Message {
    fn from(value: Box<dyn Error>) -> Self {
        Message::Err(value.into())
    }
}

impl HostPage {
    fn client_list(&self, input: &<Self as Component>::Input, context: &mut ViewContext<Self>) -> Option<ListView> {
        if input.seats.is_none() { return None; }

        let seats = input.seats.as_ref().unwrap();

        let items = seats.iter()
            .map(|(seat_info, nickname)| {
                let key = seat_info.number.to_string();

                DataItem::new(key.clone(), key)
                    .content(self.client_item(seat_info, nickname, context))
            });

        Some(
            ListView::new()
                .items(items)
        )
    }

    fn client_item(&self, seat_info: &SeatInfo, nickname: &Option<String>, context: &mut ViewContext<Self>) -> ListViewItem {
        let glyphs: [&str; _] = [
            "\u{F146}",
            "\u{F147}",
            "\u{F148}",
            "\u{F149}",
            "\u{F14A}",
            "\u{F14B}",
            "\u{F14C}",
            "\u{F14D}",
            "\u{F14E}",
        ];

        let name = match nickname {
            Some(nick) => RichText::single_paragraph([
                RichTextInline::Run(RichTextRun::plain("Player ")),
                RichTextInline::Run(RichTextRun {
                    text: nick.to_owned(),
                    is_bold: true,
                    is_italic: false,
                }),
            ]),
            None => RichText::single_paragraph([
                RichTextInline::Run(RichTextRun {
                    text: "Empty".into(),
                    is_bold: false,
                    is_italic: true,
                }),
            ]),
        };

        let has_player = nickname.is_some();

        let connection_string = seat_info.connection_string.clone();

        ListViewItem::new()
            .margin(0.0)
            .content(
                Grid::new()
                    .margin(8.0)
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .rows([GridLength::Auto, GridLength::Auto])
                    .children([
                        FontIcon::new()
                            .grid_row(0)
                            .grid_column(0)
                            .grid_row_span(2)
                            .margin(12.0)
                            .glyph(glyphs[seat_info.number])
                            .into(),
                        RichTextBlock::new()
                            .grid_column(1)
                            .grid_row(0)
                            .paragraphs(name)
                            .into(),
                        caption(connection_string.clone())
                            .grid_column(1)
                            .grid_row(1)
                            .into(),
                        Button::new()
                            .grid_column(2)
                            .grid_row(0)
                            .grid_row_span(2)
                            .is_enabled(!has_player)
                            .on_click(context.callback(move |_| Message::CopyConnString(connection_string.clone())))
                            .content(
                                StackPanel::new()
                                    .orientation(Orientation::Horizontal)
                                    .spacing(4.0)
                                    .children([
                                        FontIcon::new()
                                            .glyph("\u{E8C8}")
                                            .into(),
                                        TextBlock::new()
                                            .text("Copy")
                                            .into(),
                                    ] as [View; _])
                            )
                            .into(),
                    ] as [View; _])
            )
            .into()
    }
}

impl HasCancelMessage for HostPage {
    fn cancel_message() -> <Self as Component>::Message {
        Message::NoOp
    }
}

impl Component for HostPage {
    type Input = Input;
    type Message = Message;

    fn create(_input: &Self::Input, _context: &ComponentContext<Self>) -> Self {
        let local_ip = local_ip_address::local_ip()
            .and_then(|ip| Ok(ip.to_string()))
            .unwrap_or("127.0.0.1".into());

        HostPage {
            url: format!("{local_ip}:59959"),
        }
    }

    fn update(&mut self, message: Self::Message, context: &ComponentContext<Self>) {
        match message  {
            Message::ServerUrlChanged(url) => {
                self.url = url.clone();
            },
            Message::StartServer => {
                let url = self.url.clone();

                context.spawn_future_error(
                    async move {
                        let server = server::Server::new(url).await?;

                        app::App::tx(app::Message::ServerConnected(server));

                        Ok(Message::NoOp)
                    }
                );
            },
            Message::StopServer => {
                app::App::tx(app::Message::ServerDisconnected);
            },
            Message::Err(err) => {
                app::App::tx(app::Message::Error(err));
            },
            Message::CopyConnString(conn_string) => {
                if let Ok(ctx) = ClipboardContext::new() {
                    let _ = ctx.set_text(conn_string);
                }
            },
            Message::NoOp => {},
        }
    }

    fn view(&self, input: &Self::Input, context: &mut ViewContext<Self>) -> View {
        let mut children: Vec<View> = vec![
            title("Host game")
                .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                .grid_row(0)
                .into(),
            body("IP and port:")
                .grid_row(1)
                .into(),
            TextBox::new()
                .grid_row(2)
                .is_enabled(!input.server_is_running)
                .vertical_alignment(VerticalAlignment::Top)
                .text(self.url.clone())
                .on_text_changed(context.callback(|it: Rc<str>| Message::ServerUrlChanged(it.to_string())))
                .into(),
            StackPanel::new()
                .grid_row(3)
                .horizontal_alignment(HorizontalAlignment::Right)
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children([
                    Button::new()
                        .is_enabled(!input.server_is_running)
                        .on_click(context.message(Message::StartServer))
                        .content("Start server".to_string())
                        .into(),
                    Button::new()
                        .grid_row(3)
                        .is_enabled(input.server_is_running)
                        .on_click(context.message(Message::StopServer))
                        .content("Stop server".to_string())
                        .into(),
                ] as [View; _])
                .into(),
        ];

        if let Some(client_list) = self.client_list(input, context) {
            children.push(client_list.grid_row(4).into());
        }

        Grid::new()
            .margin(16.0)
            .rows([GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::Auto,GridLength::STAR])
            .row_spacing(8.0)
            .children(children)
            .into()
    }
}

