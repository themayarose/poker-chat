use std::fmt::Debug;
use std::{collections::HashSet, sync::Arc};
use std::net::SocketAddr;
use std::{array, error};

use rand::distr::{Alphanumeric, SampleString};

use rcgen::{generate_simple_self_signed, CertifiedKey};
use regex::regex;
use tokio_tungstenite::accept_hdr_async;
use tokio_util::sync::CancellationToken;
use uuid;
use tokio_tungstenite::{tungstenite::protocol::Message, tungstenite};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_rustls::TlsAcceptor;

use futures::{SinkExt, StreamExt, TryFutureExt, TryStreamExt};

use tokio::{net::TcpListener, sync::Mutex, net::TcpStream, self};
use tokio::sync::mpsc::{error::SendError, self};

use rustls::ServerConfig;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};

use crate::components::app::{self, App};
use crate::network::{protocol::{self, ServerMessage}, client, auth};
use crate::tokio_handle;

pub struct Server {
    pub id: uuid::Uuid,
    pub listener: TcpListener,
    pub seats: [SeatInfo; 9],

    acceptor: TlsAcceptor,
    clients: Mutex<[Option<Client>; 9]>,

    tasks: Mutex<Vec<CancellationToken>>,

}

#[derive(Clone, Debug, PartialEq)]
pub struct SeatInfo {
    pub number: usize,
    pub secret: String,
    pub connection_string: String,
}

const SECRET_SIZE: usize = 32;

impl SeatInfo {
    fn new(url: &String, number: usize) -> SeatInfo {
        let secret = Alphanumeric.sample_string(&mut rand::rng(), SECRET_SIZE);
        let seat_number = number + 1;

        let connection_info = client::ConnectionInfo {
            url: format!("wss://{url}/{seat_number}"),
            secret: secret.clone(),
        };

        SeatInfo {
            number,
            secret,
            connection_string: connection_info.into(),
        }
    }
}

impl Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
       write!(f, "id: {:?}", self.id)
    }
}

impl PartialEq for Server {
    fn eq(&self, other: &Self) -> bool {
       self.id == other.id
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    pub seat: usize,
    pub address: SocketAddr,
    pub nickname: Option<String>,

    tx: mpsc::UnboundedSender<protocol::ServerMessage>,
}

impl TryInto<client::User> for &Client {
    type Error = ();

    fn try_into(self) -> Result<client::User, Self::Error> {
        self.nickname.clone()
            .map_or(Err(()), |nickname| Ok(
                client::User {
                    seat: self.seat,
                    nickname: nickname,
                }
            ))
    }
}

#[derive(Debug)]
pub struct AcceptAnyCert(pub Arc<CryptoProvider>);

impl ClientCertVerifier for AcceptAnyCert {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error>
    {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
    {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
    {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
       self.0.signature_verification_algorithms.supported_schemes()
    }
}


fn err<S>(message: S) where S: Into<String> {
    let window_msg = app::Message::err("SERVER", message);
    App::tx(window_msg);
}

fn log<S>(message: S) where S: Into<String> {
    let window_msg = app::Message::log("SERVER", message);
    App::tx(window_msg);
}

fn make_acceptor() -> Result<(TlsAcceptor, auth::Fingerprint), Box<dyn error::Error>> {
    let CertifiedKey { cert, signing_key } = generate_simple_self_signed(vec!["localhost".to_string()])?;
    let cert_der = cert.der().clone();
    let cert_fp = auth::fingerprint(cert_der.as_slice());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signing_key));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(AcceptAnyCert(provider)))
        .with_single_cert(vec![cert_der], key_der)?;

    Ok((TlsAcceptor::from(Arc::new(config)), cert_fp))
}

impl Server {
    pub async fn new(url: String) -> Result<Arc<Self>, Box<dyn error::Error>> {
        let listener = TcpListener::bind(&url).await?;
        let (acceptor, _fingerprint) = make_acceptor()?;

        let clients: [Option<Client>; 9] = [const { None }; 9];

        let server = Server {
            id: uuid::Uuid::new_v4(),
            clients: clients.into(),
            seats: array::from_fn(|i| SeatInfo::new(&url, i)),
            acceptor,
            listener,
            tasks: vec![].into(),
        };

        Ok(Arc::new(server))
    }

    pub async fn shutdown(self: Arc<Self>) -> app::Message {
        for token in self.tasks.lock().await.iter() {
            token.cancel();
        }

        *self.tasks.lock().await = vec![];

        app::Message::NoOp
    }

    pub async fn listen(self: Arc<Self>) -> app::Message {
        loop {
            match self.listener.accept().await {
                Ok((stream, address)) => {
                    let token = CancellationToken::new();

                    let this1 = self.clone();
                    let this2 = self.clone();

                    let token1 = token.clone();
                    let token2 = token.clone();

                    let _ = tokio_handle()
                        .spawn(async move {
                            tokio::select! {
                                _ = this1.on_client_connected(
                                    stream,
                                    address
                                ) => { Ok(()) },
                                _ = token1.cancelled() => { Err(()) },
                            }
                        })
                        .and_then(|_| async move {
                            (*this2.tasks.lock().await).retain(|t| *t != token2);

                            Ok(())
                        });

                    (*self.tasks.lock().await).push(token);
                },
                Err(e) => {
                    err(format!("Connection error: {e:?}"));
                },
            }
        }
    }

    pub async fn on_client_connected(self: Arc<Self>, stream: TcpStream, addr: SocketAddr) {
        let tls = match self.acceptor.accept(stream).await {
            Ok(tls) => tls,
            Err(e) => {
                log(format!("TLS handshake failed: {e:?}"));
                return;
            },
        };

        let mut requested_seat: Option<usize> = None;

        let callback = |request: &Request, response: Response| {
            let uri = request.uri().path();

            if let Some(captures) = regex!(r"^\/(\d)$").captures(uri) {
                if let Some(seat_match) = captures.get(1) {
                    let seat = (&uri[seat_match.range()]).parse::<usize>();

                    if let Ok(seat) = seat && seat >= 1 && seat <= 9 {
                        requested_seat.get_or_insert(seat - 1);

                        return Ok(response);
                    }
                }
            }

            Err(response.map(|_| Some("No seat requested.".to_string())))
        };

        let mut ws = match accept_hdr_async(tls, callback).await {
            Ok(ws) => ws,
            Err(e) => {
                log(format!("WS handshake failed: {e:?}"));
                return;
            },
        };

        let seat = match requested_seat {
            Some(seat) => seat,
            None => {
                log(format!("Failed to assign seat to player"));
                return;
            },
        };

        if self.clients.lock().await.get(seat).flatten_ref().is_some() {
            let _ = ws.send(Message::Binary(ServerMessage::SeatTaken.into())).await;
            log(format!("Player tried to sit on a taken seat"));
            return;
        }

        // try to authenticate here

        let (tx, mut rx) = mpsc::unbounded_channel::<protocol::ServerMessage>();

        let client = Client {
            seat,
            address: addr,
            nickname: None,
            tx,
        };

        self.clients.lock().await
            .get_mut(seat)
            .map(|seat: &mut Option<Client>| *seat = Some(client));

        let (mut sink, source) = ws.split();

        let _ = self.send_to(seat, ServerMessage::Welcome(seat)).await;

        let process_source = source.try_for_each(async |msg| {
            if let Message::Binary(msg) = &msg {
                match msg.try_into() {
                    Ok(client_msg) => {
                        let result = match &client_msg {
                            protocol::ClientMessage::Join(nickname) => {
                                self.on_user_joined(seat, nickname).await
                            },
                            protocol::ClientMessage::SetNickname(nickname) => {
                                self.on_user_set_nickname(seat, nickname, &client_msg).await;

                                Some(())
                            },
                            protocol::ClientMessage::SendMessage(_) => {
                                self.on_user_send_message(seat, &client_msg).await;

                                Some(())
                            },
                            protocol::ClientMessage::Ping(_) => {
                                let server_msg = client_msg.forward(seat)
                                    .expect("Ping should always forward");

                                self.send_to(seat, server_msg).await.ok()
                            },
                            protocol::ClientMessage::Quit => {
                                self.on_user_quit(seat, &client_msg).await;
                                None
                            },

                            // At this point, no auth messages should ever be sent.
                            // Close the connection immediately.
                            protocol::ClientMessage::Smp1(_) => None,
                            protocol::ClientMessage::Smp3(_) => None,
                        };

                        result.ok_or(tungstenite::Error::AlreadyClosed)?;
                    },
                    Err(err) => {
                        log(format!("Deserialization error: {addr} sent a non msgpack message {err}"));

                        Err(tungstenite::Error::AlreadyClosed)?;
                    }
                }
            }

            Ok(())
        });

        let process_sink = async {
            while let Some(msg) = rx.recv().await {
                let _ = sink.send(Message::Binary(msg.into())).await;
            }
        };

        tokio::select! {
            _ = process_sink => {},
            _ = process_source => {},
        }

        App::tx(app::Message::ServerClientDisconnected(seat));

        log(format!("Disconnected: Seat {seat} ({addr}) disconnected"));

        self.clients.lock().await
            .get_mut(seat)
            .map(|seat: &mut Option<Client>| *seat = None);
    }

    async fn try_change_nickname(&self, seat: usize, nickname: &String) -> Option<()> {
        let changed = {
            let mut clients = self.clients.lock().await;

            let taken = clients.iter()
                .filter_map(|client| client.as_ref().and_then(|c| c.nickname.clone()))
                .collect::<HashSet<String>>()
                .contains(nickname);

            if !taken && let Some(myself) = clients.get_mut(seat) {
                myself.as_mut().and_then(|myself: &mut Client| {
                    myself.nickname = Some(nickname.clone());
                    Some(())
                });
            }

            !taken
        };

        if changed {
            App::tx(app::Message::ServerClientJoined(seat, nickname.clone()));
            Some(())
        }
        else {
            let _ = self.send_to(seat, ServerMessage::NicknameAlreadyTaken(nickname.clone())).await;
            None
        }
    }

    pub async fn broadcast(&self, message: protocol::ServerMessage) {
        let send_to: Vec<Client> = self.clients.lock().await
            .iter()
            .filter_map(|c| c.to_owned())
            .collect();

        for other in send_to {
            let _ = other.tx.send(message.clone());
        }
    }

    pub async fn broadcast_except(&self, except: usize, message: protocol::ServerMessage) {
        let send_to: Vec<Client> = self.clients.lock().await
            .iter()
            .filter_map(|c| c.to_owned().and_then(
                |c| if c.seat == except { None } else { Some(c) })
            )
            .collect();

        for other in send_to {
            let _ = other.tx.send(message.clone());
        }
    }

    pub async fn send_to(&self, to: usize, message: protocol::ServerMessage) -> Result<(), SendError<ServerMessage>> {
        if let Some(client) = self.get_client(to).await {
            client.tx.send(message.clone())?;

            return Ok(())
        }

        Err(mpsc::error::SendError(message))
    }

    pub async fn get_client(&self, seat: usize) -> Option<Client> {
        self.clients.lock().await.get(seat).and_then(|c| c.to_owned())
    }

    pub async fn get_users(&self) -> Vec<client::User> {
        self.clients.lock().await.iter()
            .filter_map(|seat| seat.as_ref().and_then(|client| client.try_into().ok()))
            .collect()
    }

    pub async fn get_user(&self, seat: usize) -> Option<client::User> {
        self.get_client(seat).await.and_then(|c| (&c).try_into().ok())
    }

    pub async fn on_user_joined(&self, seat: usize, nickname: &String) -> Option<()> {
        self.try_change_nickname(seat, nickname).await?;

        let updated_user = self.get_user(seat).await?;

        let joined_msg = protocol::ServerMessage::UserJoined(updated_user);
        let userlist_msg = protocol::ServerMessage::CurrentUsers(self.get_users().await);

        self.broadcast(joined_msg).await;

        self.send_to(seat, userlist_msg).await.ok()
    }

    pub async fn on_user_set_nickname(&self, seat: usize, nickname: &String, client_msg: &protocol::ClientMessage) {
        if self.try_change_nickname(seat, nickname).await.is_none() {
            return;
        }

        let server_msg = client_msg.forward(seat)
            .expect("SetNickname should always forward");

        self.broadcast(server_msg).await;
    }

    pub async fn on_user_send_message(&self, seat: usize, client_msg: &protocol::ClientMessage) -> Option<()> {
        if self.get_client(seat).await.is_some() {
            let server_msg = client_msg.forward(seat)
                .expect("SendMessage should always forward");

            // Send back to sender so they know their message arrived at the server.
            self.broadcast(server_msg).await;
        }
        else {
            self.send_to(seat , protocol::ServerMessage::NoNicknameError).await.ok()?;
        }

        Some(())
    }

    pub async fn on_user_quit(&self, seat: usize, client_msg: &protocol::ClientMessage) {
        let server_msg = client_msg.forward(seat)
            .expect("Quit should always forward");

        self.broadcast_except(seat , server_msg).await;
    }
}

