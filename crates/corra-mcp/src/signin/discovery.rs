use serde_json::Value;
use url::Url;

use super::{Challenge, Proof};
use crate::error::{Error, Result};
use crate::net::{Net, bare, same_origin};

const LARGEST_DOCUMENT: usize = 1 << 20;
const MOST_SIGN_IN_SERVERS: usize = 5;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    pub(crate) named: bool,
    pub(crate) resource: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) server: SignInServer,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SignInServer {
    pub(crate) issuer: String,
    pub(crate) authorize: Option<String>,
    pub(crate) token: String,
    pub(crate) register: Option<String>,
    pub(crate) revoke: Option<String>,
    pub(crate) proofs: Option<Vec<String>>,
    pub(crate) takes_documents: bool,
    pub(crate) names_itself: bool,
    pub(crate) gives_offline_access: bool,
}

impl SignInServer {
    pub(crate) fn proof(&self, named: Option<&str>) -> Proof {
        let known = |name: &str| match name {
            "client_secret_basic" => Some(Proof::Basic),
            "client_secret_post" => Some(Proof::Post),
            _ => None,
        };
        named
            .and_then(known)
            .or_else(|| self.proofs.iter().flatten().find_map(|name| known(name)))
            .unwrap_or(Proof::Basic)
    }

    pub(crate) fn takes_public_clients(&self) -> bool {
        self.proofs
            .as_ref()
            .is_none_or(|proofs| proofs.iter().any(|p| p == "none"))
    }
}

pub(crate) async fn find(net: &Net, server: &Url, challenge: &Challenge) -> Result<Found> {
    let described = resource(net, server, challenge).await?;
    let Some((resource, scopes, issuers)) = described else {
        let origin = origin(server);
        let found = metadata(net, &origin, true).await?;
        return Ok(Found {
            named: found.is_some(),
            resource: canonical(server),
            scopes: Vec::new(),
            server: match found {
                Some(server) => server,
                None => usual_places(net, server, &origin).await?,
            },
        });
    };
    let mut trouble = None;
    for issuer in issuers.iter().take(MOST_SIGN_IN_SERVERS) {
        match metadata(net, issuer, false).await {
            Ok(Some(server)) => {
                return Ok(Found {
                    named: true,
                    resource,
                    scopes,
                    server,
                });
            }
            Ok(None) => {}
            Err(e) => trouble = Some(e),
        }
    }
    Err(trouble.unwrap_or(Error::NoSignIn))
}

type Described = (String, Vec<String>, Vec<String>);

async fn resource(net: &Net, server: &Url, challenge: &Challenge) -> Result<Option<Described>> {
    let origin = origin(server);
    let well_known = format!("{origin}/.well-known/oauth-protected-resource");
    let path = server.path().trim_end_matches('/');
    let mut places = vec![format!("{well_known}{path}"), well_known];
    places.dedup();
    if let Some(named) = &challenge.metadata {
        places.insert(0, net.handed_url(named)?.to_string());
    }
    let named = |document: &Value| !strings(document, "authorization_servers").is_empty();
    let Some(document) = first(net, &places, named).await? else {
        return Ok(None);
    };
    let Some(resource) = document["resource"].as_str() else {
        return Err(Error::SignIn("the server doesn't name itself".to_string()));
    };
    if !covers(resource, server) {
        return Err(Error::SignIn(format!(
            "the server calls itself {}, which isn't its address",
            bare(resource)
        )));
    }
    Ok(Some((
        resource.to_string(),
        strings(&document, "scopes_supported"),
        strings(&document, "authorization_servers"),
    )))
}

async fn first(
    net: &Net,
    places: &[String],
    fits: impl Fn(&Value) -> bool,
) -> Result<Option<Value>> {
    let mut trouble = None;
    for place in places {
        match document(net, place).await {
            Ok(Some(document)) if fits(&document) => return Ok(Some(document)),
            Ok(_) => {}
            Err(e) => trouble = Some(e),
        }
    }
    trouble.map_or(Ok(None), Err)
}

fn covers(resource: &str, server: &Url) -> bool {
    let Ok(resource) = Url::parse(resource) else {
        return false;
    };
    let (theirs, ours) = (
        resource.path().trim_end_matches('/'),
        server.path().trim_end_matches('/'),
    );
    same_origin(&resource, server)
        && resource.fragment().is_none()
        && ours
            .strip_prefix(theirs)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

async fn metadata(net: &Net, issuer: &str, older: bool) -> Result<Option<SignInServer>> {
    let address = net.handed_url(issuer)?;
    let Some(document) = first(net, &places(&address), |_| true).await? else {
        return Ok(None);
    };
    let named = document["issuer"].as_str();
    let server = described(net, named.unwrap_or(issuer), &document)?;
    let same = match named {
        Some(named) => {
            named.trim_end_matches('/') == issuer.trim_end_matches('/')
                || (older && stands_alone(&server))
        }
        None => older,
    };
    if same {
        return Ok(Some(server));
    }
    Err(Error::SignIn(format!(
        "the sign-in server at {} calls itself {}",
        bare(issuer),
        named.map_or_else(|| "nothing".to_string(), bare)
    )))
}

fn stands_alone(server: &SignInServer) -> bool {
    let Ok(issuer) = Url::parse(&server.issuer) else {
        return false;
    };
    server
        .authorize
        .iter()
        .chain([&server.token])
        .all(|place| Url::parse(place).is_ok_and(|url| same_origin(&url, &issuer)))
}

fn places(issuer: &Url) -> Vec<String> {
    let origin = origin(issuer);
    let path = issuer.path().trim_end_matches('/');
    let mut places = vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        places.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    places
}

fn described(net: &Net, issuer: &str, document: &Value) -> Result<SignInServer> {
    let address = |name: &str| {
        document[name]
            .as_str()
            .map(|address| net.handed_url(address).map(|_| address.to_string()))
            .transpose()
    };
    let authorize = address("authorization_endpoint")?;
    let token = address("token_endpoint")?
        .ok_or_else(|| Error::SignIn(format!("{} gives out no tokens", bare(issuer))))?;
    if authorize.is_some()
        && !strings(document, "code_challenge_methods_supported")
            .iter()
            .any(|m| m == "S256")
    {
        return Err(Error::SignIn(format!(
            "{} doesn't say that it protects the code it sends back (PKCE)",
            bare(issuer)
        )));
    }
    let says = |name: &str| document[name].as_bool() == Some(true);
    Ok(SignInServer {
        issuer: issuer.to_string(),
        authorize,
        token,
        register: address("registration_endpoint")?,
        revoke: address("revocation_endpoint")?,
        proofs: document["token_endpoint_auth_methods_supported"]
            .is_array()
            .then(|| strings(document, "token_endpoint_auth_methods_supported")),
        takes_documents: says("client_id_metadata_document_supported"),
        names_itself: says("authorization_response_iss_parameter_supported"),
        gives_offline_access: strings(document, "scopes_supported")
            .iter()
            .any(|s| s == "offline_access"),
    })
}

async fn usual_places(net: &Net, server: &Url, origin: &str) -> Result<SignInServer> {
    let authorize = format!("{origin}/authorize");
    let page = net.client_for(server).get(&authorize);
    let status = net.send(page, LARGEST_DOCUMENT).await?.status;
    if !matches!(status, 200..=399 | 400 | 422) {
        return Err(Error::NoSignIn);
    }
    Ok(SignInServer {
        issuer: origin.to_string(),
        authorize: Some(authorize),
        token: format!("{origin}/token"),
        register: Some(format!("{origin}/register")),
        revoke: None,
        proofs: None,
        takes_documents: false,
        names_itself: false,
        gives_offline_access: false,
    })
}

async fn document(net: &Net, place: &str) -> Result<Option<Value>> {
    let url = net.handed_url(place)?;
    let request = net
        .client_for(&url)
        .get(url)
        .header("accept", "application/json");
    let answer = net.send(request, LARGEST_DOCUMENT).await?;
    if answer.status >= 500 {
        return Err(Error::Busy {
            status: answer.status,
            retry_after: None,
        });
    }
    if !answer.ok() {
        return Ok(None);
    }
    Ok(serde_json::from_slice::<Value>(&answer.body)
        .ok()
        .filter(Value::is_object))
}

fn strings(document: &Value, name: &str) -> Vec<String> {
    document[name]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

pub(crate) fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

pub(crate) fn canonical(server: &Url) -> String {
    let mut url = server.clone();
    url.set_fragment(None);
    url.set_query(None);
    let text = url.to_string();
    if url.path() == "/" {
        return text.trim_end_matches('/').to_string();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_may_name_itself_or_a_parent_path_and_nothing_else() {
        let server = Url::parse("https://mcp.example.com/v2/mcp").unwrap();
        for named in [
            "https://mcp.example.com/v2/mcp",
            "https://mcp.example.com/v2/mcp/",
            "https://mcp.example.com/v2",
            "https://mcp.example.com",
            "https://MCP.example.com:443/",
        ] {
            assert!(covers(named, &server), "{named}");
        }
        for named in [
            "https://other.example.com/v2/mcp",
            "https://mcp.example.com/v2/mc",
            "https://mcp.example.com/v1",
            "http://mcp.example.com/v2/mcp",
            "https://mcp.example.com/v2/mcp#part",
            "mcp",
        ] {
            assert!(!covers(named, &server), "{named}");
        }
    }

    #[test]
    fn the_places_to_look_follow_the_order_of_the_spec() {
        let with_path = Url::parse("https://auth.example.com/tenant1").unwrap();
        assert_eq!(
            places(&with_path),
            [
                "https://auth.example.com/.well-known/oauth-authorization-server/tenant1",
                "https://auth.example.com/.well-known/openid-configuration/tenant1",
                "https://auth.example.com/tenant1/.well-known/openid-configuration",
            ]
        );
        let bare = Url::parse("https://auth.example.com/").unwrap();
        assert_eq!(
            places(&bare),
            [
                "https://auth.example.com/.well-known/oauth-authorization-server",
                "https://auth.example.com/.well-known/openid-configuration",
            ]
        );
    }
}
