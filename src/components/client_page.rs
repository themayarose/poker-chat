use std::rc::Rc;

use chrono::{self, DateTime, Local};

use clipboard_rs::{Clipboard, ClipboardContext};
use windows_reactor::*;

use tokio::sync::mpsc;

use crate::components::app::{self, App};
use crate::network::client::ConnectionInfo;
use crate::network::{client, protocol};
use crate::helpers::typography::*;
use crate::helpers::error::AppError;

pub struct ClientPage {
    id: uuid::Uuid,
    nickname: String,
    connection_string: String,
    server_url: Option<String>,
    secret: Option<String>,
    connection_tx: Option<mpsc::UnboundedSender<protocol::ClientMessage>>,
    message: String,
}

#[derive(Clone)]
pub enum Message {
    PreConnectionNicknameChanged(String),
    PreConnectionUrlChanged(String),
    RequestConnection,
    TextChanged(String),
    PasteConnString,
    SendText,
    Quit,
    Err(AppError),
    NoOp,
}

#[derive(Clone)]
pub struct Input {
    pub data: client::ClientData,
}

impl PartialEq for Input {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

struct MessageContext(client::DisplayMessage, Option<usize>);

impl Into<View> for MessageContext {
    fn into(self) -> View {
        let MessageContext(message, my_seat) = self;

        let card_bg = App::get_brush("CardBackgroundFillColorSecondaryBrush");
        let highlight_bg = App::get_brush("AccentFillColorTertiaryBrush");
        let highlight_fg = App::get_brush("TextOnAccentFillColorPrimaryBrush");
        let radius = App::get_radius("ControlCornerRadius");

        Border::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .margin(Thickness::new(8.0, 8.0, 8.0, 8.0))
            .content(
                match message {
                    client::DisplayMessage::Text(now, seat, nickname, content) => {
                        let is_self = Some(seat) == my_seat;
                        let highlight_bg = if is_self { highlight_bg } else { card_bg };
                        let highlight_fg = if is_self { highlight_fg } else { None };
                        let alignment = if is_self { HorizontalAlignment::Right } else { HorizontalAlignment::Left };

                        let seat = seat + 1;

                        let mut nickname = body_strong(format!("{nickname}@seat {seat}"))
                            .vertical_alignment(VerticalAlignment::Bottom)
                            .grid_row(0)
                            .grid_column(0);

                        let mut timestamp = caption(format!("{}", now.format("%H:%M:%S")))
                            .vertical_alignment(VerticalAlignment::Bottom)
                            .grid_row(0)
                            .grid_column(1);

                        let mut message = body(content)
                            .text_wrapping(TextWrapping::WrapWholeWords)
                            .grid_row(1)
                            .grid_column(0)
                            .grid_column_span(2);

                        if let Some(brush) = highlight_fg {
                            nickname = nickname.foreground(brush);
                            timestamp = timestamp.foreground(brush);
                            message = message.foreground(brush);
                        }

                        let mut border = Border::new()
                            .horizontal_alignment(alignment)
                            .padding(12.0)
                            .content(
                                Grid::new()
                                    .row_spacing(4.0)
                                    .column_spacing(8.0)
                                    .rows([GridLength::Auto, GridLength::Auto])
                                    .columns([GridLength::STAR, GridLength::Auto])
                                    .children([
                                        nickname.into(),
                                        timestamp.into(),
                                        message.into(),
                                    ] as [View; _])
                            );

                        if let Some(brush) = highlight_bg {
                            border = border.background(brush);
                        }

                        if let Some(radius) = radius {
                            border = border.corner_radius(radius);
                        }

                        border.into()
                    },
                    client::DisplayMessage::Joined(now, _, nickname) => {
                        control_message(now, format!("{nickname} has joined the chat."))
                    },
                    client::DisplayMessage::Left(now, _, nickname) => {
                        control_message(now, format!("{nickname} has left the chat."))
                    },
                    client::DisplayMessage::NowKnownAs(now, _, old_nickname, new_nickname) => {
                        control_message(now, format!("{old_nickname} is now known as {new_nickname}."))
                    },
                    client::DisplayMessage::NicknameTaken(now, nickname) => {
                        control_message(now, format!("The nickname {nickname:?} is already taken."))
                    },
                    client::DisplayMessage::Pong(now, delta) => {
                        let delta: f64 = match delta.num_microseconds() {
                            Some(delta) => (delta as f64) / 1000.0,
                            None => f64::MAX / 1000.0,
                        };

                        control_message(now, format!("Lag: {delta}ms"))
                    },
                }
            )
            .into()
    }
}

fn control_message(now: DateTime<Local>, text: impl Into<String>) -> View {
    let mut border = Border::new()
        .horizontal_alignment(HorizontalAlignment::Center)
        .padding(8.0)
        .content(StackPanel::new().orientation(Orientation::Vertical).spacing(2.0)
            .children([
                caption(format!("{}", now.format("%H:%M:%S"))).horizontal_alignment(HorizontalAlignment::Center).into(),
                body(text).horizontal_alignment(HorizontalAlignment::Center).into(),
            ] as [View; _])
        );

    if let Some(brush) = App::get_brush("SolidBackgroundFillColorBaseAltBrush") {
        border = border.background(brush);
    }

    if let Some(radius) = App::get_radius("ControlCornerRadius") {
        border = border.corner_radius(radius);
    }

    border.into()
}

impl ClientPage {
    pub fn get_content(&self, input: &<Self as Component>::Input, context: &mut ViewContext<Self>) -> View {
        let connection_string = &self.connection_string.clone();
        let can_connect = !input.data.connected && self.secret.is_some() && self.server_url.is_some() && !self.nickname.is_empty();

        let connect = StackPanel::new()
            .grid_row(0)
            .grid_column(0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .orientation(Orientation::Vertical)
            .spacing(8.0)
            .children([
                title("Play game")
                    .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                    .into(),
                body("Nickname:")
                    .into(),
                TextBox::new()
                    .vertical_alignment(VerticalAlignment::Top)
                    .text(self.nickname.clone())
                    .is_enabled(!input.data.connected)
                    .on_text_changed(context.callback(|it: Rc<str>| Message::PreConnectionNicknameChanged(it.to_string())))
                    .into(),
                body("Connection string:")
                    .into(),
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .column_spacing(8.0)
                    .children([
                        TextBox::new()
                            .grid_column(0)
                            .vertical_alignment(VerticalAlignment::Top)
                            .text(connection_string)
                            .is_enabled(!input.data.connected)
                            .on_text_changed(context.callback(|it: Rc<str>| Message::PreConnectionUrlChanged(it.to_string())))
                            .into(),
                        Button::new()
                            .grid_column(1)
                            .content(FontIcon::new().glyph("\u{E77F}"))
                            .on_click(context.message(Message::PasteConnString))
                            .is_enabled(!input.data.connected)
                            .tooltip("Paste from clipboard"),
                    ])
                    .into(),
                Button::new()
                    .on_click(context.message(Message::RequestConnection))
                    .is_enabled(can_connect)
                    .content("Connect")
                    .into(),
                Button::new()
                    .on_click(context.message(Message::Quit))
                    .is_enabled(input.data.connected)
                    .content("Disconnect")
                    .into(),
            ] as [View; _]);

        connect.into()
    }

    fn layout(&self, input: &<Self as Component>::Input, context: &mut ViewContext<Self>) -> View {
        Grid::new()
            .columns([GridLength::Star(2.0), GridLength::Star(1.0)])
            .column_spacing(16.0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .children([
                self.game(input, context),
                self.chat(input, context),
            ])
            .into()
    }

    fn game(&self, input: &<Self as Component>::Input, context: &mut ViewContext<Self>) -> View {
        self.get_content(input, context)
        // Grid::new()
        //     .grid_column(0)
        //     .children([
        //     ] as [View; _])
    }

    fn chat(&self, input: &<Self as Component>::Input, context: &mut ViewContext<Self>) -> View {
        let messages: Vec<KeyedView> = input.data.display.iter()
            .cloned()
            .enumerate()
            .map(|(i, m)| KeyedView::new(i, MessageContext(m, input.data.seat)))
            .collect();

        let chat_bg = App::get_brush("LayerOnMicaBaseAltFillColorDefaultBrush");
        let chat_border = App::get_brush("CardStrokeColorDefaultBrush");
        let radius = App::get_radius("OverlayCornerRadius");

        let mut list = Border::new()
            .grid_row(0)
            .grid_column_span(2)
            .border_thickness(1.0)
            .padding(0.0)
            .content(
                ScrollView::new()
                    .vertical_anchor_ratio(1.0)
                    .content(ItemsRepeater::new().items(messages))
            );

        if let Some(brush) = chat_bg {
            list = list.background(brush);
        }

        if let Some(brush) = chat_border {
            list = list.border_brush(brush);

        }

        if let Some(radius) = radius {
            list = list.corner_radius(radius);
        }

        Grid::new()
            .grid_column(1)
            .rows([GridLength::STAR, GridLength::Auto])
            .columns([GridLength::STAR, GridLength::Auto])
            .row_spacing(8.0)
            .column_spacing(8.0)
            .children([
                list.into(),
                Grid::new()
                    .grid_row(1)
                    .grid_column(0)
                    .key_accelerators(KeyAccelerators::new([
                        KeyAccelerator::new(
                            AcceleratorKey::Enter,
                            AcceleratorModifiers::None,
                            context.message(Message::SendText)
                        ),
                    ]))
                    .children([
                        TextBox::new()
                            .text(self.message.clone())
                            .is_enabled(input.data.connected)
                            .on_text_changed(context.callback(|it: Rc<str>| Message::TextChanged(it.to_string())))
                            .into()
                    ] as [View; _])
                    .into(),
                Button::new()
                    .grid_row(1)
                    .grid_column(1)
                    .is_enabled(input.data.connected)
                    .on_click(context.message(Message::SendText))
                    .content("Send")
                    .into(),
            ] as [View; _])
            .into()
    }
}

impl Component for ClientPage {
    type Message = Message;
    type Input = Input;

    fn create(input: &Self::Input, _context: &ComponentContext<Self>) -> Self {
        ClientPage {
            id: input.data.id,
            nickname: input.data.nickname.clone(),
            server_url: input.data.url.clone(),
            connection_string: "".into(),
            secret: None,
            connection_tx: input.data.tx.clone(),
            message: "".into(),
        }
    }

    fn input_changed(&mut self, input: &Self::Input, _context: &ComponentContext<Self>) {
       self.connection_tx = input.data.tx.clone();
    }

    fn update(&mut self, message: Self::Message, context: &ComponentContext<Self>) {
        match message {
            Message::PreConnectionUrlChanged(connection_string) => {
                self.connection_string = connection_string.clone();

                if let Ok(conn_info) = ConnectionInfo::try_from(connection_string) {
                    self.server_url = Some(conn_info.url.clone());
                    self.secret = Some(conn_info.secret.clone());
                }
            },
            Message::PreConnectionNicknameChanged(nickname) => {
                self.nickname = nickname;
            },
            Message::RequestConnection => {
                if let Some(url) = self.server_url.clone() && let Some(secret) = self.secret.clone() {
                    let id = self.id;
                    let nickname = self.nickname.clone();
                    let encoded_nickname = urlencoding::encode(nickname.as_str()).to_string();
                    let url = format!("{url}/{encoded_nickname}");

                    app::App::tx(app::Message::ClientConnectionRequested(id, url, nickname, secret));
                }
            },
            Message::TextChanged(msg) => {
                self.message = msg;
            },
            Message::PasteConnString => {
                if let Ok(ctx) = ClipboardContext::new() {
                    if let Ok(text) = ctx.get_text() {
                        let _ = context.sender().send(Message::PreConnectionUrlChanged(text));
                    }
                }
            },
            Message::SendText => {
                if let Some(tx) = self.connection_tx.clone() {
                    if self.message.starts_with("/nick") {
                        let (_, new_nick) = self.message.split_at(5);
                        let new_nick = new_nick.trim();

                        let _ = tx.send(protocol::ClientMessage::SetNickname(new_nick.into()));
                    }
                    else if self.message.starts_with("/ping") {
                        let _ = tx.send(protocol::ClientMessage::Ping(Local::now()));
                    }
                    else if self.message.starts_with("/quit") {
                        let _ = tx.send(protocol::ClientMessage::Quit);
                    }
                    else {
                        let _ = tx.send(protocol::ClientMessage::SendMessage(self.message.clone()));
                    }
                }

                self.message = "".into();
            },
            Message::Quit => {
                if let Some(tx) = self.connection_tx.clone() {
                    let _ = tx.send(protocol::ClientMessage::Quit);
                    app::App::tx(app::Message::ClientDisconnected(self.id));
                }
            },
            Message::Err(err) => {
                app::App::tx(err.into());
            },
            Message::NoOp => {}
        }
    }

    fn view(&self, input: &Self::Input, context: &mut ViewContext<Self>) -> View {
        let nickname = &input.data.nickname;
        let seat = input.data.seat.and_then(|s| Some(s + 1));
        let url = input.data.url.clone().unwrap_or("no url".to_string());

        let title = if input.data.connected {
            let seat_status = match seat {
                Some(seat) => format!("on seat {seat}"),
                None => "unseated".into(),
            };

            format!("{nickname} {seat_status} at {url}")
        }
        else { "(disconnected)".into() };

        let tag = input.data.id.to_string();

        let mut border = Border::new()
            .vertical_alignment(VerticalAlignment::Stretch);

        if let Some(tabview_bg) = App::get_brush("TabViewItemHeaderBackgroundSelected") {
            border = border.background(tabview_bg.to_owned());
        }

        TabViewItem::new()
            .vertical_alignment(VerticalAlignment::Stretch)
            .header(title)
            .tag(tag)
            .content(
                border
                    .padding(16.0)
                    .content(self.layout(input, context))
            )
            .into()
    }
}
