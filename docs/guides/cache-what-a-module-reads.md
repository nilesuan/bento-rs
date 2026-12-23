# Cache what a module reads

A cache keeps an answer for a while, so that the next request for it does not go back to its source. It may forget the answer at any moment, and the answer may be out of date: a cache saves work, and must never be needed. The port is `platform::cache::Cache`, bytes under keys, each with a time to live, in the process's memory or on a server that speaks the Redis protocol ([caches](../architecture.md#databases-and-caches-per-module)).

The worked example is [`CachedCustomerDirectory`](../../modules/orders/infrastructure/src/customers.rs). It remembers which customers exist, so that placing orders asks the users module once for each customer, not once for each order.

Cache a read when it is asked for far more often than its answer changes, when its source costs more to ask than a cache does, and when its answer may be wrong for a while. Otherwise make the read itself cheaper, with an index for example.

## Which strategy

In short: ask the cache, then the source; write to the source alone; and let entries expire, or delete them after a write of the module's own.

| Strategy | What it does | In the template | Does it fit? |
| --- | --- | --- | --- |
| [Cache-aside](https://learn.microsoft.com/en-us/azure/architecture/patterns/cache-aside), or [lazy loading](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/Strategies.html#Strategies.LazyLoading) | The code asks the cache. On a miss, it asks the source, and puts the answer in the cache | `CachedCustomerDirectory` | Yes: copy it |
| [Read-through](https://docs.oracle.com/en/middleware/standalone/coherence/15.1.1/develop-applications/caching-data-sources.html) | The code asks only the cache, which loads what it misses | The same wrapper, as its use case sees it: `PlaceOrder` asks a `CustomerDirectory`, and knows of no cache. Also the [identity provider's keys](../../modules/identity/infrastructure/src/oidc.rs), which have a cache of their own | Yes: the wrapper loads from the port that it wraps |
| [Write-around](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/DAX.consistency.html#DAX.consistency.strategies-for-writes.write-around) | A write goes to the source alone. The entry stays as it was until it expires | Every write today | Yes, when the old answer will do for as long as the time to live |
| [Write-through](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/Strategies.html#Strategies.WriteThrough) | Each write puts the new value in the cache too | Nowhere | Only for the module's own data, and there [deleting the entry](#when-the-module-changes-the-data) is better |
| [Write-back, or write-behind](https://docs.oracle.com/en/middleware/standalone/coherence/15.1.1/develop-applications/caching-data-sources.html#GUID-2BF0F78C-A741-4A35-818C-1C93709B86CA) | A write goes to the cache, which passes it on to the source later | Nowhere | No: the cache may forget the write before Postgres has it, and a module's data lives in its own schema ([rule 4](../../AGENTS.md#rules)). Work that can wait is a [job](run-work-in-the-background.md) |
| [Negative caching](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/DAX.consistency.html#DAX.consistency.negative-caching) | "Not found" is remembered too | Not for customers. In effect, for the provider's keys: the provider is asked about an unknown key once a minute at most | [It depends](#not-found) |

## What never goes in a cache

Rule numbers are those of [AGENTS.md](../../AGENTS.md#rules).

- **What a caller may do**: decisions, policies and roles, and any fact that can change and that a policy may test (the module's `condition_keys`), such as an order's status. A permission taken away must be gone at the caller's next request (rule 13, and [the access module's rules](../../modules/access/AGENTS.md)).
- **Rollouts.** A feature turned off is off at the next check, and off whenever its rollout cannot be read (rule 15, and [rollouts](../architecture.md#rollouts)).
- **What is read to be changed**, which comes from the writer ([ADR 0012](../adr/0012-module-resources.md)). `CancelOrder` reads an order with `find_by_id`, asks the authorizer about it, and saves it only if the stored order still has the status that was read. From a cache, it would ask the authorizer about an old status, and its save would be refused, with `orders.changed_concurrently`, for as long as the old entry stays. So a wrapper never caches a repository's `find_by_id`: it passes the call on.
- **Secrets**, which are stored only as hashes (rule 14).
- **What must not be lost before it expires**, such as the identity module's revoked tokens. That is not a cache: it runs on the module's `cache_server`, and an error is an error ([what is not a cache](../architecture.md#databases-and-caches-per-module)).
- **Personal data that is not in the [data inventory](../product/privacy.md#data-inventory).** `customer-exists:<user id>` has its row there, which says how long it is kept. Deleting a user does not delete it: it expires.

## 1. Wrap the port

The wrapper is one more adapter of the port, in the module's `infrastructure`. It holds the adapter it wraps, `inner`, and the module's cache:

```rust
#[async_trait]
impl CustomerDirectory for CachedCustomerDirectory {
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
        let key = Self::key(id);
        match self.cache.get(&key).await {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(error = ?err, "the orders cache failed; asking the directory")
            }
        }
        let exists = self.inner.exists(id).await?;
        if exists && let Err(err) = self.cache.set(&key, b"1", Self::TTL).await {
            tracing::debug!(error = ?err, "the orders cache failed; the answer is not remembered");
        }
        Ok(exists)
    }
}
```

- **A cache that fails is a miss.** The directory answers instead, so it must be able to take every read while the cache is down. The failure is logged at DEBUG, since the cache logs its own outages.
- **An error of the source is never remembered**: `?` returns it before `set`.
- **The use case stays as it was.** It asks the authorizer before it asks the port, so what is remembered reaches only callers who may have it.

## 2. Choose the key, the value and the time to live

- **The key** says what was asked, with everything that the answer depends on: `customer-exists:<id>`. If the answer depends on who asks, so must the key, or one caller gets another's answer. Use ids, not email addresses: whoever runs the cache server can read its keys. On a cache server, the module's name goes in front, so two modules never meet.
- **The value** is as little as the use case needs, here a `1`. For more, store a type of the wrapper's own, which derives serde's traits: the domain's types do not. While a release rolls out, it shares the cache server with the one before, and each reads the other's entries: when you change what a value holds, change its key too, and take a value that you cannot read for a miss.
- **The time to live** is how long the answer may be wrong. Ask what the worst is that a wrong answer does meanwhile, and write it in the wrapper's doc, beside the constant: `CachedCustomerDirectory` says that a user who was deleted still counts as a customer for up to 10 minutes, and why that does no harm. Short is enough: for a key read once a second, one minute saves 59 loads of 60, and an hour hardly more. For personal data, it is also how long the entry outlives an erasure. The longest is a year (`MAX_TTL`).

## 3. Wire it in the server

Only `server` picks the wrapper (rule 5), in [`server/src/modules.rs`](../../server/src/modules.rs):

```rust
let customers: Arc<dyn CustomerDirectory> = Arc::new(CachedCustomerDirectory::new(
    Arc::new(UsersCustomerDirectory::new(user_directory.clone())),
    adapters.orders_cache,
));
```

A module's first cache needs a field like `orders_cache` in `Adapters`: `resources.module("orders")?.cache` in `Modules::postgres`, and a `MemoryCache` where everything is in memory.

## 4. Test it

- **Add the wrapper to the port's contract**, so that it answers as every other adapter does (rule 12). `cached()`, in the [orders contract](../../modules/orders/infrastructure/tests/contract.rs), passes `someone_who_signs_up_later_is_a_customer_from_then_on`, which fails if "does not exist" is remembered.
- **Test beside the wrapper** that a second read does not reach the source, and that the source still answers when the cache fails: `a_customer_who_exists_is_looked_up_once` and `without_its_cache_the_directory_still_answers`.

`cargo test -p orders-infrastructure` runs them all, without a cache server.

## When the module changes the data

An entry about another module's data is left to expire: modules do not announce what they change, which would take [events](../architecture.md#not-included-yet). An entry about the module's own data can be deleted by the write that changes it. No module of the template does this yet. Say that a catalog module's port has a `summary(id)`, which reads what the catalog shows of a product, beside the `find_by_id` that a change starts from. The wrapper caches `summary` as in step 1, and passes every other call on. After a write, which takes what the change was decided on, as the [conventions](../conventions.md#domain-modelling) ask, it deletes the entry:

```rust
async fn update(&self, product: &Product, read: Timestamp) -> Result<(), AppError> {
    let updated = self.inner.update(product, read).await;
    // After an error too: the write may be saved, and only its answer lost,
    // or refused, since another instance has changed the product.
    if let Err(err) = self.cache.delete(&Self::key(product.id())).await {
        tracing::debug!(error = ?err, "the catalog cache failed; the old answer may be read until it expires");
    }
    updated
}
```

- **Write first, then delete.** The other way round, a read between the two puts the old answer back, as [Microsoft's page](https://learn.microsoft.com/en-us/azure/architecture/patterns/cache-aside) says too.
- **Delete, don't set**, as write-through would. Neither reaches another instance's memory, but two writes at once may set their values in the wrong order, and a value that nobody reads again takes up room.
- **Load what you cache through `Database::writer()`.** From a replica that lags, the next read would load the old answer again, and keep it for a whole time to live.
- **Keep the time to live short all the same**, since a delete can miss. It does not reach another instance's memory, and it reaches a replica of the cache server only once that has caught up. It can fail, and it never runs when the request ends right after the write. And a read that loaded the old answer just before the write can put it back just after the delete.
- **Only what the write can name can be deleted**: the port deletes one key at a time. The pages of a list have a key for each cursor and limit, so they can only expire. The pages of a customer's orders are not cached at all: `ListCustomerOrders` asks the authorizer about each order, with its status.
- **Test it by reading before the write as well as after.** Otherwise nothing is cached yet, and the test passes whether or not the wrapper deletes.

## "Not found"

Remember "not found" only if it may still be the answer for a whole time to live after there is something to find. Someone may sign up at any moment, and then place an order, so the orders module does not.

The provider's keys are the other case. They are fetched all at once, and again for a key id that is not among them, but once a minute at most, so tokens with made-up key ids cannot make the server call the provider for each request. The price is that a key which the provider publishes within that minute is refused until it is over.

Where callers choose the ids, each one not found would take an entry of its own. Keep those for seconds, or they fill the cache.

## Many misses at once

When an entry expires, every request that asks for it at that moment misses, and each of them asks the source. For customers, that is a read by primary key each: leave it so. When the source is slow, or limits its calls, let one request load, and the others wait for what it gets. `OidcTokens::key` does so for the provider's keys, which are in the process's memory:

```rust
if let Some(key) = self.cached(kid, true) {
    return Ok(Some(key));
}
let _one_at_a_time = self.fetching.lock().await;
// Another request may have fetched them while this one waited.
if self.cached(kid, true).is_none() && self.due() {
    self.refetch().await;
}
```

- **Look again once you hold the lock**, or each request that waited loads too.
- **Count a load that found nothing, or failed.** `due()` lets one start each minute, so the requests that waited do not each try again.
- **The lock is tokio's `Mutex`**, which can be held across an `.await`. The [conventions](../conventions.md#async-and-traits) say not to hold one there; this is the exception, since waiting for the load is the point. One lock suits one entry, here the whole set of keys.

**Over the `Cache` port, a lock is not enough.** While the cache is down, each request that waited misses again, and they load one after another: the last of 20 waits for 20 loads, not for one as it would without a lock. Share the load instead, so that it holds up only the requests for its own key:

- **Keep a map from each key to its load in progress**: a `Weak` to a tokio `OnceCell`, which the requests for that key hold. The first of them fills it, with `get_or_init`, and the others take what it got, an error too. The cell goes with the last of them, so a later request loads again.
- **Drop the loads that have ended** as you add one, with `loads.retain(|_, load| load.strong_count() > 0)`. Otherwise the map grows with every key ever asked for.
- **Keep an error in an `Arc`**, since an `AppError` cannot be cloned. Give each request `AppError::internal(arc)` if it is internal, so that the logs still say what failed, and if not, a new one with its kind, code and message.

Either way, give the load a timeout, as the provider's HTTP client has: every request that waits, waits for it. Each instance loads once for itself, which is few enough.

## Where the entries live

| | Without `CACHE_URL` | With it |
| --- | --- | --- |
| Kept in | the memory of each instance (`MemoryCache`), which starts empty | a Redis or Valkey that every instance shares (`RedisCache`) |
| Room | 10,000 entries for each module, whatever their size | what the server is given |
| When full | the expired entries go, or else the one closest to expiring | as the server's `maxmemory-policy` says |

Without a cache server, two instances may give different answers until their entries expire.

Every cache server runs without cluster mode, whichever module it serves ([ADR 0104](../adr/0104-run-every-modules-cache-server-without-cluster-mode.md)).

The server that `CACHE_URL` names also keeps what must not be lost, such as the identity module's revoked tokens and counts of attempts, unless `IDENTITY_CACHE_URL` names another. The one that keeps them must be set to `noeviction`: a revoked token whose entry is evicted works again until it expires. Once full, it refuses what is new. A module whose cache fills it only misses more, but signing in and signing out fail. So before a module caches much, keep the two apart:

- **Give that module a server of its own**, with `<MODULE>_CACHE_URL`. Its cache starts empty there, and nothing else moves.
- **Or give the identity module one**, with `IDENTITY_CACHE_URL`, by the steps of "Moving the list" in [run the image](run-the-image.md#3-run-it-in-kubernetes): every instance stops for them.

The server that does not hold the identity module's entries may then evict, with `allkeys-lru` for example. No code changes.

Nothing counts hits and misses yet ([observability plan](../product/observability-plan.md#what-is-not-measured)).
