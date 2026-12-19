//! **AWS's own endpoints, and the operations its APIs name** (Ponto step
//! 18c, part 2: SigV4 for AWS itself).
//!
//! **Where a signature goes.** A SigV4 entry whose host is AWS's own
//! domain, [`DOMAIN`], signs for AWS's API endpoints under it
//! ([`endpoint`]): `<service>.amazonaws.com`, `<service>.<region>.amazonaws.com`,
//! ECR's `api.ecr.<region>.amazonaws.com`, and a bucket's name in front of
//! S3's. Never any other name there, such as an instance's, a load
//! balancer's or an API Gateway's, which are anybody's. The key itself
//! never leaves the way out, and each signature covers the host it was
//! made for, so this is a wall for signatures, not for the key.
//!
//! **What a request does.** Most of AWS's APIs don't say a change by their
//! method: a query API names its operation in `Action`, in its query or a
//! form body; a JSON one in `X-Amz-Target`; a CBOR one in its path; and
//! nearly every request is a `POST`. [`Facts`] reads each name a request
//! gives, and its entry's `OP service:Name` lists rule it
//! ([`crate::rules::with_operation`]).
//!
//! **A name loosens only where AWS reads it**: at the endpoint of a service
//! [`NAMED`] lists, signed for that service. A REST API, as S3's and
//! Lambda's are, ignores a name, so there one only ever tightens what the
//! method and route say. **Two names that differ** are both read, and the
//! request always asks: AWS acts on one of them. **A form body is read as
//! AWS reads it**, gzipped or not (j2's B2 on #1468); one in any other
//! encoding, or too big to unpack, might name anything.

use hyper::header::{HeaderMap, CONTENT_ENCODING, CONTENT_TYPE};
use std::io::Read as _;

/// **AWS's own domain**: a SigV4 entry with it among its hosts signs for
/// AWS's API endpoints under it.
pub(crate) const DOMAIN: &str = "amazonaws.com";

/// **The services whose requests name their operation**: each one's
/// endpoint -- what comes before the region in its host -- and the name its
/// requests are signed for. Each answers a query API, a JSON one, or both,
/// and nothing else at that endpoint. One that answers REST there too, as
/// SES's `email` does (v1 and v2 under one name), isn't listed: a REST
/// request there could carry a name it ignores.
const NAMED: &[(&str, &str)] = &[
    // Query APIs, by `Action`.
    ("ec2", "ec2"),
    ("iam", "iam"),
    ("sts", "sts"),
    ("sns", "sns"),
    ("rds", "rds"),
    ("cloudformation", "cloudformation"),
    ("autoscaling", "autoscaling"),
    ("elasticloadbalancing", "elasticloadbalancing"),
    ("elasticache", "elasticache"),
    ("redshift", "redshift"),
    // CloudWatch: query, and CBOR by its path.
    ("monitoring", "monitoring"),
    // SQS: JSON, and query before it.
    ("sqs", "sqs"),
    // JSON APIs, by `X-Amz-Target`.
    ("dynamodb", "dynamodb"),
    ("kms", "kms"),
    ("logs", "logs"),
    ("ssm", "ssm"),
    ("secretsmanager", "secretsmanager"),
    ("ecs", "ecs"),
    ("api.ecr", "ecr"),
    ("events", "events"),
    ("states", "states"),
    ("kinesis", "kinesis"),
    ("firehose", "firehose"),
    ("cloudtrail", "cloudtrail"),
    ("organizations", "organizations"),
    ("athena", "athena"),
    ("glue", "glue"),
    ("codebuild", "codebuild"),
    ("acm", "acm"),
    ("ec2-instance-connect", "ec2-instance-connect"),
];

/// **The endpoints whose requests are signed for another name** (j2's
/// follow-up on #2133): AWS's tools sign for a service's `signingName`,
/// which isn't always its endpoint's label, and AWS refuses a scope for the
/// wrong one. Every one-label endpoint whose name differs in botocore
/// 1.43.124's service models (`endpointPrefix` and `signingName`); those of
/// two labels or more [`endpoint`] doesn't take, but ECR's API, which
/// [`NAMED`] has. Only [`scope`] reads it: what the way out lets through
/// goes by the endpoint, not the name it's signed for.
const SIGNED_AS: &[(&str, &str)] = &[
    ("agent-registry-control", "agent-registry"),
    ("agreement-marketplace", "aws-marketplace"),
    ("appconfigdata", "appconfig"),
    ("appstream2", "appstream"),
    ("bedrock-agent", "bedrock"),
    ("bedrock-agent-runtime", "bedrock"),
    ("bedrock-agentcore-control", "bedrock-agentcore"),
    ("bedrock-data-automation", "bedrock"),
    ("bedrock-data-automation-runtime", "bedrock"),
    ("bedrock-runtime", "bedrock"),
    ("cassandra-streams", "cassandra"),
    ("cloudhsmv2", "cloudhsm"),
    ("cloudsearchdomain", "cloudsearch"),
    ("cloudwatch-omni", "cloudwatch"),
    ("contact-lens", "connect"),
    ("data-signer", "signer"),
    ("deployment-marketplace", "aws-marketplace"),
    ("discovery-marketplace", "aws-marketplace"),
    // SES, v1 and v2 both.
    ("email", "ses"),
    ("eventsv2", "events"),
    ("forecastquery", "forecast"),
    ("iam-toolbox", "iam"),
    ("identity-chime", "chime"),
    ("ivsrealtime", "ivs"),
    ("mail-manager", "ses"),
    ("media-pipelines-chime", "chime"),
    ("meetings-chime", "chime"),
    ("memory-db", "memorydb"),
    ("messaging-chime", "chime"),
    ("migrationhub-config", "mgh"),
    ("models-v2-lex", "lex"),
    ("oidc", "sso-oauth"),
    ("partnercentral-prm", "partnercentral"),
    ("personalize-events", "personalize"),
    ("personalize-runtime", "personalize"),
    ("pinpoint", "mobiletargeting"),
    ("reporting-marketplace", "aws-marketplace"),
    ("runtime-v2-lex", "lex"),
    ("s3-control", "s3"),
    ("servicecatalog-appregistry", "servicecatalog"),
    ("voice-chime", "chime"),
];

/// The endpoints with two labels before their region.
const TWO_LABELS: &[&str] = &["api.ecr"];

/// **Whether `host` is one of AWS's API endpoints, and which**: `ec2` for
/// `ec2.us-west-2.amazonaws.com` and `ec2.amazonaws.com`, `api.ecr` for
/// `api.ecr.eu-west-1.amazonaws.com`, `s3` for a bucket's host in front of
/// S3's (`photos.s3.us-east-1.amazonaws.com`). `None` for any other name.
pub(crate) fn endpoint(host: &str) -> Option<String> {
    let rest = host.strip_suffix(".amazonaws.com")?;
    let l: Vec<&str> = rest.split('.').collect();
    match l.as_slice() {
        [s] if service(s) => Some(s.to_string()),
        [b, "s3"] if bucket(b) => Some("s3".into()),
        [s, r] if service(s) && region(r) => Some(s.to_string()),
        [b, "s3", r] if bucket(b) && region(r) => Some("s3".into()),
        [a, s, r] if region(r) && TWO_LABELS.contains(&format!("{a}.{s}").as_str()) => {
            Some(format!("{a}.{s}"))
        }
        _ => None,
    }
}

/// **The service and region a request to `host` is signed for**, as AWS's
/// tools pick them (#1935 section 3, step 1): a named service's signing
/// name ([`NAMED`]: `ecr` at `api.ecr`), or one [`SIGNED_AS`] lists (`ses`
/// at `email`), a FIPS endpoint's as its service's, else its endpoint's
/// (`s3` at a bucket's host); the host's region, else `us-east-1`, where AWS's global
/// endpoints sign (`iam.amazonaws.com`, `s3.amazonaws.com`). `None` where
/// [`endpoint`] is.
pub(crate) fn scope(host: &str) -> Option<(String, String)> {
    let at = endpoint(host)?;
    // **A FIPS endpoint signs as its service** (`ec2-fips` as `ec2`).
    let plain = at.strip_suffix("-fips").unwrap_or(&at);
    let service = NAMED
        .iter()
        .chain(SIGNED_AS)
        .find(|(e, _)| *e == plain)
        .map_or_else(|| plain.to_string(), |(_, s)| s.to_string());
    // The region is the last label when there is one: a bucket's name in
    // front may look like one too.
    let last = host.strip_suffix(".amazonaws.com")?.rsplit('.').next()?;
    let region = if region(last) { last } else { "us-east-1" };
    Some((service, region.to_string()))
}

/// **A service's label in an endpoint**: a DNS label that starts with a
/// letter, `ec2-fips` as much as `ec2`.
fn service(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// **A region's name**: two letters, one or two words, and a number, as
/// `us-east-1`, `ap-southeast-4` and `us-gov-west-1`. Never an instance's
/// `compute-1`, nor a website's `s3-website-us-east-1`.
pub(crate) fn region(r: &str) -> bool {
    let p: Vec<&str> = r.split('-').collect();
    let word = |s: &&str| (2..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase());
    let n = p.len();
    (3..=4).contains(&n)
        && p[0].len() == 2
        && word(&p[0])
        && p[1..n - 1].iter().all(word)
        && (1..=2).contains(&p[n - 1].len())
        && p[n - 1].bytes().all(|b| b.is_ascii_digit())
}

/// **A bucket's name, one DNS label**, as S3's virtual-hosted addresses put
/// it in front of a host. A bucket whose name has a dot can't be reached
/// that way over TLS, so its tools send its path instead.
pub(crate) fn bucket(b: &str) -> bool {
    (1..=63).contains(&b.len())
        && b.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !b.starts_with('-')
        && !b.ends_with('-')
}

/// **What a request to an AWS endpoint says it is**, but for its body: the
/// service it's signed for, whether AWS reads an operation's name there,
/// and each name it gives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    /// The service its signature's scope names, by whichever key.
    service: Option<String>,
    /// **AWS reads an operation's name there**: its host is the endpoint
    /// of a service [`NAMED`] lists, and it's signed for that service.
    pub(crate) by_name: bool,
    /// Each name it gives in `X-Amz-Target`, its query's `Action` and a
    /// CBOR path; `None` for one that isn't a name.
    names: Vec<Option<String>>,
    /// **Its body may be a form**, whose `Action` AWS would read: it isn't
    /// sent as JSON or CBOR alone.
    form: bool,
    /// **It says its body is a form** (`application/x-www-form-urlencoded`),
    /// at an endpoint other than S3's: read to tighten, where AWS doesn't
    /// read a name (j2's N3 on #1468), as SES v1's `email` does.
    declared: bool,
    /// How its body is encoded ([`Encoding`]).
    encoding: Encoding,
}

/// **How a request's body is encoded**, by its `Content-Encoding`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Encoding {
    /// None said, or `identity`.
    #[default]
    Identity,
    /// `gzip` alone, which AWS unpacks before it reads a form.
    Gzip,
    /// Anything else, or more than one: its form can't be read here.
    Other,
}

/// **What a request names**, its body read: the service it's signed for,
/// whether AWS reads its operation's name there, and that name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Named {
    pub(crate) service: Option<String>,
    pub(crate) by_name: bool,
    pub(crate) op: Op,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// It names none.
    Unnamed,
    One(String),
    /// **Two names, or one that isn't a name**: AWS would act on one of
    /// them, so it always asks. Each as given, one that isn't a name as `?`.
    Several(Vec<String>),
}

/// **What a request to `host` says it is**, if `host` is one of AWS's
/// endpoints.
pub(crate) fn facts(
    host: &str,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Option<Facts> {
    let at = endpoint(host)?;
    let service = crate::sigv4::service_of(headers, query);
    let by_name = service
        .as_deref()
        .is_some_and(|s| NAMED.iter().any(|(e, n)| *e == at && *n == s));
    let mut names: Vec<Option<String>> = headers
        .get_all("x-amz-target")
        .iter()
        .map(|v| v.to_str().ok().and_then(|t| op(t.rsplit('.').next()?)))
        .collect();
    names.extend(actions(query.unwrap_or("")));
    if let Some(o) = cbor(path) {
        names.push(o);
    }
    let types: Vec<&[u8]> = headers
        .get_all(CONTENT_TYPE)
        .iter()
        .map(|v| v.as_bytes())
        .collect();
    let one = match types.as_slice() {
        [t] => Some(String::from_utf8_lossy(t).trim_start().to_ascii_lowercase()),
        _ => None,
    };
    let form = one.as_deref().is_none_or(|t| {
        ![
            "application/x-amz-json-",
            "application/json",
            "application/x-amz-cbor-",
            "application/cbor",
        ]
        .iter()
        .any(|p| t.starts_with(p))
    });
    let declared = at != "s3"
        && one
            .as_deref()
            .is_some_and(|t| t.starts_with("application/x-www-form-urlencoded"));
    let codings: Vec<String> = headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .flat_map(|v| {
            String::from_utf8_lossy(v.as_bytes())
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| !c.is_empty())
                .collect::<Vec<_>>()
        })
        .collect();
    let encoding = match codings
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["identity"] => Encoding::Identity,
        ["gzip"] | ["x-gzip"] => Encoding::Gzip,
        _ => Encoding::Other,
    };
    Some(Facts {
        service,
        by_name,
        names,
        form,
        declared,
        encoding,
    })
}

/// **A body as AWS reads it**: as it came, or gzip unpacked, every member,
/// up to [`crate::sigv4::BODY_MAX`]. `None` for any other encoding, or one
/// that doesn't unpack whole within that.
fn unpacked(body: &[u8], encoding: Encoding) -> Option<std::borrow::Cow<'_, [u8]>> {
    match encoding {
        Encoding::Identity => Some(std::borrow::Cow::Borrowed(body)),
        Encoding::Gzip => {
            let mut out = Vec::new();
            let max = crate::sigv4::BODY_MAX as u64;
            flate2::read::MultiGzDecoder::new(body)
                .take(max + 1)
                .read_to_end(&mut out)
                .ok()?;
            (out.len() as u64 <= max).then_some(std::borrow::Cow::Owned(out))
        }
        Encoding::Other => None,
    }
}

impl Facts {
    /// **Whether its body names an operation too**: where AWS reads one,
    /// and the body may be a form; or, to tighten only, where it says it's
    /// a form at an endpoint other than S3's (N3).
    pub(crate) fn needs_body(&self) -> bool {
        (self.by_name && self.form) || self.declared
    }

    /// **What it names, `body` read**: `None` for a body that wasn't, which
    /// might name any operation where [`Self::needs_body`]. **Gzipped, as
    /// AWS unpacks it** (B2); in any other encoding, or too big unpacked,
    /// it might name any.
    pub(crate) fn named(&self, body: Option<&[u8]>) -> Named {
        let mut names = self.names.clone();
        if self.needs_body() {
            match body.and_then(|b| unpacked(b, self.encoding)) {
                Some(b) => names.extend(actions(&String::from_utf8_lossy(&b))),
                None => names.push(None),
            }
        }
        let mut distinct: Vec<String> = Vec::new();
        for n in &names {
            let n = n.clone().unwrap_or_else(|| "?".into());
            if !distinct.contains(&n) {
                distinct.push(n);
            }
        }
        let op = match (names.iter().any(Option::is_none), distinct.len()) {
            (_, 0) => Op::Unnamed,
            (false, 1) => Op::One(distinct.remove(0)),
            _ => Op::Several(distinct),
        };
        Named {
            service: self.service.clone(),
            by_name: self.by_name,
            op,
        }
    }
}

impl Named {
    /// **The operation a held request names, as its card shows it and a yes
    /// names it**: `ec2:RunInstances`, or each name it gives. Only where
    /// AWS reads one.
    pub(crate) fn shown(&self) -> Option<String> {
        let service = self.service.as_deref().filter(|_| self.by_name)?;
        match &self.op {
            Op::Unnamed => None,
            Op::One(o) => Some(format!("{service}:{o}")),
            Op::Several(os) => Some(format!("{service}:{}", os.join(", "))),
        }
    }
}

/// **An operation's name**: letters and digits, as AWS names them.
fn op(s: &str) -> Option<String> {
    ((1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| s.to_string())
}

/// **Each `Action` in a query or a form**, its name in any case, decoded as
/// a form is (`+` a space).
fn actions(form: &str) -> Vec<Option<String>> {
    let decoded =
        |s: &str| String::from_utf8_lossy(&crate::swap::decode(&s.replace('+', " "))).into_owned();
    form.split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            decoded(k)
                .eq_ignore_ascii_case("action")
                .then(|| op(&decoded(v)))
        })
        .collect()
}

/// **A CBOR request's operation, by its path** (Smithy's RPC v2):
/// `/service/<service>/operation/<name>`.
fn cbor(path: &str) -> Option<Option<String>> {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        [s, _, o, name]
            if s.eq_ignore_ascii_case("service") && o.eq_ignore_ascii_case("operation") =>
        {
            Some(op(name))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderValue;

    fn headers(h: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in h {
            m.append(
                hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    /// `Authorization` signed for `service`, by any key: the scope is all
    /// [`facts`] reads of it.
    fn signed_for(service: &str) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261105/us-east-1/{service}/aws4_request, \
             SignedHeaders=host;x-amz-date, Signature={}",
            "0".repeat(64)
        )
    }

    /// **The service and region AWS's tools sign a request for** (#1935
    /// section 3, step 1): a named service's signing name, the host's
    /// region, else `us-east-1`, where AWS's global endpoints sign. None
    /// off AWS's endpoints.
    #[test]
    fn a_hosts_scope_is_its_endpoints_service_and_its_region() {
        for (host, want) in [
            ("sqs.us-west-2.amazonaws.com", Some(("sqs", "us-west-2"))),
            ("iam.amazonaws.com", Some(("iam", "us-east-1"))),
            ("s3.amazonaws.com", Some(("s3", "us-east-1"))),
            (
                "api.ecr.eu-west-1.amazonaws.com",
                Some(("ecr", "eu-west-1")),
            ),
            (
                "lambda.us-east-2.amazonaws.com",
                Some(("lambda", "us-east-2")),
            ),
            (
                "photos.s3.ap-southeast-4.amazonaws.com",
                Some(("s3", "ap-southeast-4")),
            ),
            // A bucket named like a region, on S3's global endpoint.
            ("eu-west-1.s3.amazonaws.com", Some(("s3", "us-east-1"))),
            // **Signed for another name** (j2 on #2133): SES, Bedrock's
            // runtimes, Pinpoint, and a FIPS endpoint as its service.
            ("email.us-west-2.amazonaws.com", Some(("ses", "us-west-2"))),
            (
                "bedrock-runtime.us-east-1.amazonaws.com",
                Some(("bedrock", "us-east-1")),
            ),
            (
                "bedrock-agent-runtime.eu-central-1.amazonaws.com",
                Some(("bedrock", "eu-central-1")),
            ),
            (
                "pinpoint.us-east-1.amazonaws.com",
                Some(("mobiletargeting", "us-east-1")),
            ),
            (
                "ec2-fips.us-east-1.amazonaws.com",
                Some(("ec2", "us-east-1")),
            ),
            (
                "email-fips.us-west-2.amazonaws.com",
                Some(("ses", "us-west-2")),
            ),
            (
                "sqs-fips.us-gov-west-1.amazonaws.com",
                Some(("sqs", "us-gov-west-1")),
            ),
            ("ec2-1-2-3-4.compute-1.amazonaws.com", None),
            ("example.com", None),
        ] {
            let got = scope(host);
            assert_eq!(
                got.as_ref().map(|(s, r)| (s.as_str(), r.as_str())),
                want,
                "{host}"
            );
        }
        // Each listed once, as a label an endpoint can have, and none that
        // `NAMED` already names.
        let mut seen = std::collections::BTreeSet::new();
        for (at, name) in SIGNED_AS {
            assert!(seen.insert(*at), "{at} twice");
            assert!(service(at) && service(name), "{at}: {name}");
            assert!(NAMED.iter().all(|(n, _)| n != at), "{at}");
            assert_ne!(at, name);
        }
    }

    /// **AWS's endpoints, and nothing else under its domain**: a service's
    /// in a region and global, ECR's API, and a bucket's in front of S3's.
    /// Not an instance's, a load balancer's, an API's or a website's.
    #[test]
    fn only_aws_s_own_endpoints_are_its() {
        for (host, at) in [
            ("ec2.us-west-2.amazonaws.com", "ec2"),
            ("iam.amazonaws.com", "iam"),
            ("sts.amazonaws.com", "sts"),
            ("sts.us-gov-west-1.amazonaws.com", "sts"),
            ("dynamodb.ap-southeast-4.amazonaws.com", "dynamodb"),
            ("ec2-fips.us-east-1.amazonaws.com", "ec2-fips"),
            ("api.ecr.eu-west-1.amazonaws.com", "api.ecr"),
            ("s3.amazonaws.com", "s3"),
            ("s3.us-east-1.amazonaws.com", "s3"),
            ("photos.s3.amazonaws.com", "s3"),
            ("photos-2026.s3.eu-central-1.amazonaws.com", "s3"),
            ("lambda.us-east-1.amazonaws.com", "lambda"),
        ] {
            assert_eq!(endpoint(host).as_deref(), Some(at), "{host}");
        }
        for host in [
            "amazonaws.com",
            "ec2-3-80-1-2.compute-1.amazonaws.com",
            "my-lb-1234.us-east-1.elb.amazonaws.com",
            "abc123.execute-api.us-east-1.amazonaws.com",
            "photos.s3-website-us-east-1.amazonaws.com",
            "photos.s3-website.us-east-1.amazonaws.com",
            "mydb.c9akciq32.us-east-1.rds.amazonaws.com",
            "api.other.us-east-1.amazonaws.com",
            "-bad.s3.amazonaws.com",
            "a.b.s3.us-east-1.amazonaws.com",
            "ec2.us-east-1.amazonaws.com.evil.test",
            "ec2.us-east-1.amazonaws.co",
            "ec2.useast1.amazonaws.com",
            "Ec2.us-east-1.amazonaws.com",
        ] {
            assert_eq!(endpoint(host), None, "{host}");
        }
        for r in [
            "us-east-1",
            "eu-central-2",
            "us-isob-east-1",
            "ap-southeast-4",
        ] {
            assert!(region(r), "{r}");
        }
        for r in [
            "compute-1",
            "us-east",
            "us-east-123",
            "u-east-1",
            "us-east-1a",
            "us--1",
        ] {
            assert!(!region(r), "{r}");
        }
    }

    /// **Each name a request gives, where AWS reads it**: a query's, a
    /// form's, `X-Amz-Target`'s and a CBOR path's; two that differ, or one
    /// that isn't a name, are several; none is unnamed.
    #[test]
    fn a_request_names_its_operation_each_way_aws_reads_one() {
        let ec2 = headers(&[
            ("authorization", &signed_for("ec2")),
            (
                "content-type",
                "application/x-www-form-urlencoded; charset=utf-8",
            ),
        ]);
        let host = "ec2.us-east-1.amazonaws.com";
        let f = facts(host, &ec2, "/", None).unwrap();
        assert!(f.by_name && f.needs_body());
        let one = |s: &str| Op::One(s.into());
        let n = f.named(Some(b"Action=DescribeInstances&Version=2016-11-15"));
        assert_eq!(n.op, one("DescribeInstances"));
        assert_eq!(n.shown().as_deref(), Some("ec2:DescribeInstances"));
        // **By its query**, a GET as much as a POST, in any case.
        let f = facts(
            host,
            &ec2,
            "/",
            Some("action=TerminateInstances&InstanceId.1=i-1"),
        )
        .unwrap();
        assert_eq!(f.named(Some(b"")).op, one("TerminateInstances"));
        // Decoded as a form is.
        let f = facts(host, &ec2, "/", Some("%41ction=Run%49nstances")).unwrap();
        assert_eq!(f.named(Some(b"")).op, one("RunInstances"));
        // **Two that differ**, by the query and the body, or twice in one.
        let f = facts(host, &ec2, "/", Some("Action=DescribeInstances")).unwrap();
        assert_eq!(
            f.named(Some(b"Action=TerminateInstances")).op,
            Op::Several(vec![
                "DescribeInstances".into(),
                "TerminateInstances".into()
            ])
        );
        let f = facts(host, &ec2, "/", None).unwrap();
        assert!(matches!(
            f.named(Some(b"Action=DescribeInstances&ACTION=TerminateInstances"))
                .op,
            Op::Several(_)
        ));
        // The same name twice is one.
        assert_eq!(
            f.named(Some(b"Action=DescribeInstances&Action=DescribeInstances"))
                .op,
            one("DescribeInstances")
        );
        // **One that isn't a name**, or a form body unread, might be any.
        assert_eq!(
            f.named(Some(b"Action=Describe%2FInstances")).op,
            Op::Several(vec!["?".into()])
        );
        assert_eq!(f.named(None).op, Op::Several(vec!["?".into()]));
        assert_eq!(f.named(Some(b"Version=2016-11-15")).op, Op::Unnamed);
        // **A JSON API's, by X-Amz-Target**: its body is JSON, so never a
        // form's.
        let ddb = |target: &str| {
            headers(&[
                ("authorization", &signed_for("dynamodb")),
                ("content-type", "application/x-amz-json-1.0"),
                ("x-amz-target", target),
            ])
        };
        let host = "dynamodb.us-east-1.amazonaws.com";
        let f = facts(host, &ddb("DynamoDB_20120810.DescribeTable"), "/", None).unwrap();
        assert!(f.by_name && !f.needs_body());
        assert_eq!(f.named(None).op, one("DescribeTable"));
        let f = facts(
            host,
            &ddb("DynamoDB_20120810.DescribeTable"),
            "/",
            Some("Action=DeleteTable"),
        )
        .unwrap();
        assert!(matches!(f.named(None).op, Op::Several(_)));
        let mut two = ddb("DynamoDB_20120810.DescribeTable");
        two.append(
            "x-amz-target",
            HeaderValue::from_static("DynamoDB_20120810.DeleteTable"),
        );
        assert!(matches!(
            facts(host, &two, "/", None).unwrap().named(None).op,
            Op::Several(_)
        ));
        // **Sent as JSON, but with a second content type**, it may be a form.
        let mut both = ddb("DynamoDB_20120810.DescribeTable");
        both.append(
            "content-type",
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let f = facts(host, &both, "/", None).unwrap();
        assert_eq!(
            f.named(Some(b"Action=DeleteTable")).op,
            Op::Several(vec!["DescribeTable".into(), "DeleteTable".into()])
        );
        // **A CBOR API's, by its path.**
        let cw = headers(&[
            ("authorization", &signed_for("monitoring")),
            ("content-type", "application/cbor"),
            ("smithy-protocol", "rpc-v2-cbor"),
        ]);
        let f = facts(
            "monitoring.us-east-1.amazonaws.com",
            &cw,
            "/service/GraniteServiceVersion20100801/operation/DeleteAlarms",
            None,
        )
        .unwrap();
        assert_eq!(f.named(None).op, one("DeleteAlarms"));
    }

    /// **AWS reads a name only at a listed service's endpoint, signed for
    /// it**: not at a REST API's (S3, Lambda), not signed for another
    /// service, not unsigned, and not at another service's endpoint.
    #[test]
    fn a_name_is_read_only_where_aws_reads_it() {
        let target = |service: &str| {
            headers(&[
                ("authorization", &signed_for(service)),
                ("x-amz-target", "DynamoDB_20120810.DescribeTable"),
            ])
        };
        let by_name = |host: &str, h: &HeaderMap| facts(host, h, "/", None).unwrap().by_name;
        assert!(by_name(
            "dynamodb.us-east-1.amazonaws.com",
            &target("dynamodb")
        ));
        assert!(by_name("api.ecr.us-east-1.amazonaws.com", &target("ecr")));
        assert!(by_name("iam.amazonaws.com", &target("iam")));
        assert!(!by_name(
            "lambda.us-east-1.amazonaws.com",
            &target("lambda")
        ));
        assert!(!by_name(
            "lambda.us-east-1.amazonaws.com",
            &target("dynamodb")
        ));
        assert!(!by_name(
            "dynamodb.us-east-1.amazonaws.com",
            &target("lambda")
        ));
        assert!(!by_name("photos.s3.us-east-1.amazonaws.com", &target("s3")));
        assert!(!by_name("email.us-east-1.amazonaws.com", &target("ses")));
        assert!(!by_name("ecr.us-east-1.amazonaws.com", &target("ecr")));
        assert!(!by_name(
            "dynamodb.us-east-1.amazonaws.com",
            &headers(&[("x-amz-target", "DynamoDB_20120810.DescribeTable")])
        ));
        // Its names are still read, to tighten.
        let f = facts(
            "lambda.us-east-1.amazonaws.com",
            &target("lambda"),
            "/",
            None,
        )
        .unwrap();
        let n = f.named(None);
        assert_eq!(n.op, Op::One("DescribeTable".into()));
        assert_eq!(n.shown(), None, "shown only where AWS reads it");
        // **A presigned address's scope** says its service too.
        let f = facts(
            "sts.amazonaws.com",
            &HeaderMap::new(),
            "/",
            Some("Action=GetCallerIdentity&X-Amz-Credential=AKID%2F20261105%2Fus-east-1%2Fsts%2Faws4_request"),
        )
        .unwrap();
        assert!(f.by_name);
        assert!(facts("api.test", &target("dynamodb"), "/", None).is_none());
    }

    /// `parts`, each gzipped as a member of its own, one after another.
    fn gz(parts: &[&[u8]]) -> Vec<u8> {
        use std::io::Write as _;
        let mut out = Vec::new();
        for p in parts {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(p).unwrap();
            out.extend(e.finish().unwrap());
        }
        out
    }

    /// **A gzipped form is read as AWS unpacks it** (j2's B2 on #1468):
    /// every member, within the bound, so `?Action=DescribeAlarms` with a
    /// gzipped `Action=DeleteAlarms` is two names. One in any other
    /// encoding, or in two, or that doesn't unpack whole within the bound,
    /// might name anything.
    #[test]
    fn a_gzipped_form_is_read_as_aws_unpacks_it() {
        let cw = |enc: &str| {
            headers(&[
                ("authorization", &signed_for("monitoring")),
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-encoding", enc),
            ])
        };
        let host = "monitoring.us-east-1.amazonaws.com";
        let f = facts(host, &cw("gzip"), "/", Some("Action=DescribeAlarms")).unwrap();
        assert_eq!(
            f.named(Some(
                gz(&[b"Action=DeleteAlarms&AlarmNames.member.1=x"]).as_slice()
            ))
            .op,
            Op::Several(vec!["DescribeAlarms".into(), "DeleteAlarms".into()])
        );
        let f = facts(host, &cw("gzip"), "/", None).unwrap();
        let one = |s: &str| Op::One(s.into());
        assert_eq!(
            f.named(Some(gz(&[b"Action=PutMetricData&Namespace=x"]).as_slice()))
                .op,
            one("PutMetricData")
        );
        assert_eq!(
            facts(host, &cw("x-gzip"), "/", None)
                .unwrap()
                .named(Some(gz(&[b"Action=DescribeAlarms"]).as_slice()))
                .op,
            one("DescribeAlarms")
        );
        // **A second member hides nothing.**
        assert_eq!(
            f.named(Some(
                gz(&[b"Action=PutMetricData&", b"Action=DeleteAlarms"]).as_slice()
            ))
            .op,
            Op::Several(vec!["PutMetricData".into(), "DeleteAlarms".into()])
        );
        // Said gzipped, but not: it might be anything.
        let anything = Op::Several(vec!["?".into()]);
        assert_eq!(f.named(Some(b"Action=DescribeAlarms")).op, anything);
        // **Any other encoding, or two.**
        for enc in ["br", "deflate", "gzip, gzip", "gzip, br"] {
            let f = facts(host, &cw(enc), "/", None).unwrap();
            assert_eq!(
                f.named(Some(b"Action=DescribeAlarms")).op,
                anything,
                "{enc}"
            );
        }
        assert_eq!(
            facts(host, &cw("identity"), "/", None)
                .unwrap()
                .named(Some(b"Action=DescribeAlarms"))
                .op,
            one("DescribeAlarms")
        );
        // **Bigger than the bound unpacked**: not read past it.
        let big = vec![b'a'; crate::sigv4::BODY_MAX + 1];
        assert_eq!(f.named(Some(gz(&[big.as_slice()]).as_slice())).op, anything);
    }

    /// **A form it says it sends is read to tighten where AWS doesn't read
    /// a name** (j2's N3 on #1468): at SES v1's `email`, never at S3's, and
    /// not a REST API's JSON.
    #[test]
    fn a_declared_form_is_read_to_tighten_where_aws_reads_no_name() {
        let form = |service: &str| {
            headers(&[
                ("authorization", &signed_for(service)),
                (
                    "content-type",
                    "application/x-www-form-urlencoded; charset=utf-8",
                ),
            ])
        };
        let f = facts("email.us-east-1.amazonaws.com", &form("ses"), "/", None).unwrap();
        assert!(!f.by_name && f.needs_body());
        let n = f.named(Some(b"Action=PutIdentityPolicy&Identity=x"));
        assert_eq!(n.op, Op::One("PutIdentityPolicy".into()));
        assert_eq!(n.shown(), None, "shown only where AWS reads it");
        let s3 = facts("photos.s3.us-east-1.amazonaws.com", &form("s3"), "/", None).unwrap();
        assert!(!s3.needs_body());
        let json = headers(&[
            ("authorization", &signed_for("lambda")),
            ("content-type", "application/json"),
        ]);
        let lambda = facts("lambda.us-east-1.amazonaws.com", &json, "/", None).unwrap();
        assert!(!lambda.needs_body());
    }
}
