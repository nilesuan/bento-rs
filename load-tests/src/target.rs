//! A server that answers, and the users who send it requests.

use std::{collections::HashSet, fs, net::SocketAddr, time::Duration};

use anyhow::Context;
use hyper::Method;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{
    client::Connection,
    operations::{PAGE, User},
};

/// How many users send requests: a prime, so that each comes to send each
/// kind of request, whatever the mix.
const USERS: usize = 61;

/// How many orders each has at first: two pages of the list.
const ORDERS: usize = 2 * PAGE;

/// Clock ticks in a second, as Linux counts them for programs (`USER_HZ`):
/// 100 on every machine that Bento is built for.
const TICKS: u32 = 100;

pub struct Target {
    pub address: SocketAddr,
    pub users: Vec<User>,
    /// The process that answers, if it is known.
    pub process: Option<u32>,
    /// The orders that each user placed as they signed up.
    first_orders: Vec<Vec<String>>,
}

/// What a process has used until now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub cpu: Duration,
    /// The most memory that it held at once, in bytes.
    pub memory: u64,
}

impl Target {
    /// The server at `address`, with users who have signed up and placed
    /// orders there.
    pub async fn new(address: SocketAddr, process: Option<u32>) -> anyhow::Result<Self> {
        let mut signing_up = JoinSet::new();
        for number in 0..USERS {
            signing_up.spawn(sign_up(address, number));
        }
        let mut all = Vec::with_capacity(USERS);
        while let Some(signed_up) = signing_up.join_next().await {
            all.push(signed_up?.context("signing up a user to send requests")?);
        }
        let (users, first_orders) = all.into_iter().unzip();
        Ok(Self {
            address,
            users,
            process,
            first_orders,
        })
    }

    /// The CPU time and the memory that the server has used: `None` where the
    /// system does not say so in `/proc`.
    pub fn usage(&self) -> Option<Usage> {
        let process = self.process?;
        let read = |file: &str| fs::read_to_string(format!("/proc/{process}/{file}")).ok();
        usage(&read("stat")?, &read("status")?)
    }

    /// What is wrong with the orders that the server has, if anything, once it
    /// has confirmed `placed`: each order that it confirmed is there once, and
    /// no other, but for those that the users `in_doubt` sent.
    pub async fn check_orders(
        &self,
        placed: &[(usize, String)],
        in_doubt: &[usize],
    ) -> anyhow::Result<Vec<String>> {
        let mut confirmed: Vec<HashSet<&str>> = self
            .first_orders
            .iter()
            .map(|orders| orders.iter().map(String::as_str).collect())
            .collect();
        let mut repeated = 0;
        for (whose, order) in placed {
            if let Some(orders) = confirmed.get_mut(*whose) {
                repeated += usize::from(!orders.insert(order));
            }
        }
        let mut listing = JoinSet::new();
        for (whose, user) in self.users.iter().enumerate() {
            let (address, token) = (self.address, user.token.clone());
            listing.spawn(async move { anyhow::Ok((whose, orders_of(address, &token).await?)) });
        }
        let (mut lost, mut twice, mut unknown) = (0, 0, 0);
        while let Some(listed) = listing.join_next().await {
            let (whose, listed) = listed??;
            let Some(confirmed) = confirmed.get(whose) else {
                continue;
            };
            let distinct: HashSet<&str> = listed.iter().map(String::as_str).collect();
            let in_doubt = in_doubt.iter().filter(|user| **user == whose).count();
            lost += confirmed.difference(&distinct).count();
            twice += listed.len() - distinct.len();
            unknown += distinct
                .difference(confirmed)
                .count()
                .saturating_sub(in_doubt);
        }
        Ok([
            (lost, "that it confirmed are not in the user's list"),
            (repeated, "were confirmed under the id of another"),
            (twice, "are in the user's list more than once"),
            (
                unknown,
                "are in a user's list, and it confirmed none of them",
            ),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} orders {what}"))
        .collect())
    }
}

/// Signs a user up at `address`, and places their first orders.
async fn sign_up(address: SocketAddr, number: usize) -> anyhow::Result<(User, Vec<String>)> {
    let mut connection = Connection::open(address).await?;
    let email = format!("load-{number}@example.com");
    let password = random()?;
    let body = json!({ "email": email, "name": "Load", "password": password });
    let session = connection
        .json(Method::POST, "/api/v1/auth/sign-up", None, Some(&body))
        .await?;
    let token = text(&session, "accessToken")?;
    let mut orders = Vec::with_capacity(ORDERS);
    for number in 0..ORDERS {
        let body = json!({ "totalCents": 1000 + number });
        let order = connection
            .json(Method::POST, "/api/v1/orders", Some(&token), Some(&body))
            .await?;
        orders.push(text(&order, "id")?);
    }
    let user = User {
        id: text(&session, "userId")?,
        email,
        password,
        token,
        order: orders.first().cloned().unwrap_or_default(),
    };
    Ok((user, orders))
}

/// The ids of all the orders of the user whose `token` it is, a page after
/// another.
async fn orders_of(address: SocketAddr, token: &str) -> anyhow::Result<Vec<String>> {
    let mut connection = Connection::open(address).await?;
    let mut ids = Vec::new();
    let mut after = String::new();
    loop {
        let path = format!("/api/v1/orders?limit=100{after}");
        let page = connection
            .json(Method::GET, &path, Some(token), None)
            .await?;
        let items = page.get("items").and_then(Value::as_array);
        for item in items.context("a list without items")? {
            ids.push(text(item, "id")?);
        }
        match page.get("nextCursor").and_then(Value::as_str) {
            Some(cursor) => after = format!("&after={cursor}"),
            None => return Ok(ids),
        }
    }
}

fn text(value: &Value, name: &str) -> anyhow::Result<String> {
    let text = value.get(name).and_then(Value::as_str);
    Ok(text
        .with_context(|| format!("an answer without {name}"))?
        .to_owned())
}

/// 48 random characters, for a password or a key that lasts one run.
pub fn random() -> anyhow::Result<String> {
    (0..3)
        .map(|_| Ok(format!("{:016x}", getrandom::u64()?)))
        .collect::<Result<_, getrandom::Error>>()
        .context("no random numbers")
}

/// What `/proc/<pid>/stat` and `/proc/<pid>/status` say of a process.
fn usage(stat: &str, status: &str) -> Option<Usage> {
    // The second field, the program's name, may hold spaces, within its
    // parentheses. The CPU time in user mode and in the kernel are the 14th
    // and the 15th.
    let (_, fields) = stat.rsplit_once(") ")?;
    let mut ticks = fields.split(' ').skip(11).map(str::parse::<u32>);
    let ticks = ticks.next()?.ok()? + ticks.next()?.ok()?;
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let peak: u64 = peak.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(Usage {
        cpu: Duration::from_secs(1) * ticks / TICKS,
        memory: peak * 1024,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_process_used_is_read_from_proc() {
        let stat = "7 (a name) S) S 1 7 7 0 -1 4194560 900 0 3 0 250 30 11 12 20 0 9 0 5 6 7";
        let status = "Name:\ta name) S\nVmPeak:\t  900 kB\nVmHWM:\t  212 kB\nVmRSS:\t   90 kB\n";

        let used = Usage {
            cpu: Duration::from_millis(2800),
            memory: 212 * 1024,
        };
        assert_eq!(usage(stat, status), Some(used));
        assert_eq!(usage("", status), None);
        assert_eq!(usage(stat, ""), None);
    }
}
