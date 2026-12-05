# Parallax software provenance policy

Aperture adopts this policy for third-party software it builds, runs, or distributes, including native clients, build tools, and test images. Other Parallax projects can use the same review record. A license establishes rights to use and distribute a component. A provenance review establishes who can change it, build it, and deliver it to Parallax.

## Review requirements

For each new component or material change, record its purpose, version or revision, deployment scope, review date, evidence links, and outstanding questions. Document each of the following.

| Area | Evidence to record |
| --- | --- |
| Corporate ownership and control | Identify the legal entity and jurisdiction, parent and controlling interests, and any disclosed voting or board rights. Record unknown beneficial ownership explicitly. |
| Governance and principal maintainers | Identify the governing body, maintainers with merge or release authority, and how those roles are assigned or transferred. Review bindings and forks separately from their upstream engine. |
| Commercial sponsors | Record disclosed investors, sponsors, and funded maintainers. Identify any documented rights over technical decisions or distribution. |
| Transitive dependencies | Inventory resolved runtime and build dependencies, native libraries, generated bindings, and image base layers. Retain the lockfile or SBOM for the reviewed build and investigate changes in publishers or origins. |
| Build and distribution | Trace source revision through build infrastructure to release publisher, registry, and artifact. Record immutable revisions or digests, signing or attestation evidence where available, and how the consumed artifact was verified. |

Record a decision to adopt, defer, or exclude, the person or team making it, its scope, and the evidence still needed. Reopen the review when control, release maintainers, source location, build infrastructure, or distribution channels change. On upgrades, compare the resolved dependencies and artifact identities against the previous record. Keep known gaps visible when selecting candidates or qualifying a production release.

## Aperture engine decisions

The Aperture project selected the following roles on 2026-12-03. The evidence identifies principal organizations and some disclosed participants. Beneficial ownership, the complete investor and sponsor chains, release permissions, transitive publishers, and builder attestations remain open across the stack.

| Engine | Decision | Principal organization and evidence |
| --- | --- | --- |
| Valkey | Retain for caching and coordination | Linux Foundation project governed by its maintainer Technical Steering Committee. The Foundation lists industry supporters including AWS, Google Cloud, and Oracle. [Project leadership](https://valkey.io/leadership/) · [Linux Foundation partners](https://www.linuxfoundation.org/press/valkey-welcomes-new-partners-amid-growing-momentum) |
| YugabyteDB | Select for distributed SQL | YugabyteDB, Inc. identifies its headquarters in Sunnyvale, California and publishes a list of investors. The database server is Apache-2.0 licensed and provides the PostgreSQL-compatible YSQL interface. [Company and investors](https://www.yugabyte.com/about/) · [Corporate identity](https://trust.yugabyte.com/privacy-compliance/privacy-policy/) · [Database FAQ](https://docs.yugabyte.com/stable/faq/general/) |
| FoundationDB | Select for distributed transactions | Apple publishes the upstream engine and native client. The Rust binding has a separate community-maintained repository and release path. [Apple upstream](https://github.com/apple/foundationdb) · [Rust binding](https://github.com/foundationdb-rs/foundationdb-rs) |
| Aerospike | Retain for hyperscale NoSQL | Aerospike, Inc. is a Delaware corporation with headquarters in California, LEI `25490068S7QZKI0C7I33`. Its disclosed investors include Sumeru Equity Partners and Alsop Louie Partners. [LEI issuer record](https://lei.bloomberg.com/leis/view/25490068S7QZKI0C7I33) · [Company financing announcement](https://aerospike.com/press-release/aerospike-closes-109m-in-growth-capital-from-sumeru-equity-partners/) |
| Tarantool | Remove from Aperture | The project identifies VK Tech and its Moscow address. Aperture excluded this engine on corporate-backing grounds. [Tarantool contacts](https://www.tarantool.io/contacts/) |
| Picodata | Remove from Aperture | Moscow-based Picodata LLC identifies itself as part of Arenadata Group. Aperture excluded this engine on corporate-backing grounds. [Company and group](https://picodata.io/en/about/) · [Registered address](https://www.picodata.io/about/) |
| VoltDB | Alternative outside the selected stack | Volt Active Data, Inc. is based in Bedford, Massachusetts. Its in-memory transactional model and stored procedures would require a separate integration and workload review. [Company](https://www.voltactivedata.com/company/contact/) · [Execution model](https://docs.voltactivedata.com/v15docs/UsingVoltDB/IntroHowVoltDBWorks.php) |

## Confidential worker candidates

On December 5, 2026, Aperture found two documented Russian institutional connections in the [confidential worker proposal](confidential-computing-projects.md).

| Component and scope | Evidence and consequence |
| --- | --- |
| PostgreSQL, originally evaluated for Trustee storage | PostgreSQL lists **Postgres Professional, Russia**, as a major contributing sponsor. The company lists a Moscow office. Community PostgreSQL publishes its own core-team appointment process. Aperture's Trustee pilot runs on Valkey. For a site that needs PostgreSQL, evaluate the package publisher and support supplier independently of upstream sponsorship. [Sponsor roster](https://www.postgresql.org/about/contributing/) · [Sponsorship criteria](https://www.postgresql.org/about/policies/sponsorship/) · [Core team](https://www.postgresql.org/developer/core/) · [Company contacts](https://postgrespro.ru/contacts) · [Storage drill](confidential-computing-projects.md#trustee-storage-drill) |
| QEMU, a Kata hypervisor | Kata 4.4.0 pins its standard QEMU source to **v11.1.3**. In that tag, the record/replay implementation credits the **Institute for System Programming of the Russian Academy of Sciences**. The institute also identifies its accepted upstream patches. The AMD64 artifact review below scopes this finding to the two selected CPU profiles. [Kata version lock](https://github.com/kata-containers/kata-containers/blob/4.4.0/versions.yaml) · [Tagged QEMU source](https://github.com/qemu/qemu/blob/v11.1.3/replay/replay.c) · [Institute's account](https://www.ispras.ru/en/technologies/qemu/) |

The Confidential Containers 0.24.0 steering roster names Red Hat, Intel, IBM, Alibaba, AMD, Rivos, NVIDIA and Microsoft. Trustee's tagged code-owner file delegates review to its maintainer team. Its 0.23.0 GitHub release publisher is listed on the steering roster with NVIDIA. Kata documents an elected Architecture Committee. These records identify no Russian organization in control of those projects. [Steering roster](https://github.com/confidential-containers/confidential-containers/blob/v0.24.0/MAINTAINERS) · [Trustee owners](https://github.com/confidential-containers/trustee/blob/v0.23.0/CODEOWNERS) · [Release record](https://api.github.com/repos/confidential-containers/trustee/releases/tags/v0.23.0) · [Kata governance](https://github.com/kata-containers/community/blob/b00421e78edd2b74a47bcf8622a4cb262919a23b/README.md)

libkrun 1.19.8 names six code owners. Its release publisher is one of them. Edgeless Systems identifies itself as German and disclosed a seed round led by Berlin-based SquareOne. The reviewed records leave beneficial ownership, other sponsor rights, effective signing access, transitive publishers and device firmware open. Retain the runtimes as evaluation candidates. A policy covering **any upstream contribution** would also flag the reviewed QEMU source even if its institutional contributor had no control over the release. [libkrun owners](https://github.com/libkrun/libkrun/blob/v1.19.8/CODEOWNERS) · [libkrun release](https://api.github.com/repos/libkrun/libkrun/releases/tags/v1.19.8) · [Edgeless company](https://www.edgeless.systems/about-us) · [Disclosed financing](https://www.edgeless.systems/edgeless-systems-raises-5m-to-advance-confidential-computing)

### Kata 4.4.0 AMD64 release

**Keep upstream Kata for the SEV-SNP and TDX CPU pilot.** On December 5 we hashed the complete Go runtime bundle and matched GitHub's release digest. Both shipped CPU configurations set `confidential_guest = true` and select the same QEMU executable. It reported version 11.1.3 and listed only `kvm` under `-accel help`. [Kata release](https://github.com/kata-containers/kata-containers/releases/tag/4.4.0) · [Published artifact digest](https://api.github.com/repos/kata-containers/kata-containers/releases/assets/760792548)

| Inspected artifact | SHA-256 |
| --- | --- |
| `kata-go-static-4.4.0-amd64.tar.zst` | `240723fd052e538acf2c95a0126abda77d41078702a65783ebc2967f4829a0d6` |
| `/opt/kata/bin/qemu-system-x86_64` inside that bundle | `6e13ce1d046211bb2d9208e09503fc7280014be8924223f2ffd56d2a9607454d` |

Kata's x86-64 build disables QEMU's Tiny Code Generator (TCG). QEMU compiles the full `replay.c` implementation only with TCG and selects a stub otherwise. The stub includes a public header carrying the institute's attribution. This resolves the question about the full replay implementation in these two profiles. Source attribution and the wider dependency review still apply. [Kata build settings](https://github.com/kata-containers/kata-containers/blob/4.4.0/tools/packaging/scripts/configure-hypervisor.sh) · [QEMU build rule](https://github.com/qemu/qemu/blob/v11.1.3/replay/meson.build) · [Stub](https://github.com/qemu/qemu/blob/v11.1.3/replay/stubs-system.c) · [Attributed header](https://github.com/qemu/qemu/blob/v11.1.3/include/system/replay.h)

If a future review disqualifies a shipped QEMU component, change the QEMU build or pin a reviewed hypervisor fork. Fork Kata if carrying the integration requires a Kata change that upstream cannot supply. A Kata fork retaining the same QEMU revision inherits the same source history. A Parallax release would need a maintainer for upstream security fixes, preserved license notices, verifiable builds and fresh key-release tests on each supported hardware profile.

## Artifacts used by Aperture

For the 2026-12-03 virtual host profile, Aperture adopted Parallax's MIT-licensed ZhQL parser at `cc87fdcbbd75c7a54d042f584d040c9a559592a6` and the official MCP Python SDK 2.3.0 for the operator process. PyPI identifies the SDK publisher's project as a series of LF Projects, LLC. The Rust gateway uses the existing locked rustix and tempfile packages directly for directory-relative opens and atomic registration. Certbot 5.10.0 is an optional operator executable. The loopback ACME test used Ubuntu's Pebble `2.3.1+ds-1` package, SHA-256 `f1597a5a90db1fec9ebdf358c225c6ffed5e6cb519b9795a0f6cf412b342c0ba`. Publisher signing, builder attestations and the full sponsor and release-authority review remain open. [ZhQL revision](https://github.com/Parallax-Web-Services/zhql/tree/cc87fdcbbd75c7a54d042f584d040c9a559592a6) · [MCP SDK](https://pypi.org/project/mcp/2.3.0/) · [Operator pins](../tools/requirements-vhosts.txt) · [Certbot](https://github.com/certbot/certbot) · [Pebble](https://github.com/letsencrypt/pebble)

The Rust clients are SQLx for YugabyteDB, redis-rs for Valkey, Aerospike's Rust client, and foundationdb-rs over the FoundationDB C client. Cargo records the resolved graph, registry checksums, and Git revision. The FoundationDB binding is pinned to upstream commit `c5076331d5e535d74f9f493bcad62671097532ff` for its process-wide network startup and shutdown handling. [Manifest](../Cargo.toml) · [Lockfile](../Cargo.lock) · [Binding source](https://github.com/foundationdb-rs/foundationdb-rs/blob/c5076331d5e535d74f9f493bcad62671097532ff/foundationdb/src/api.rs)

For the Linux x86-64 fixture, the native `libfdb_c.x86_64.so` matched the SHA-256 digest in Apple's 7.4.8 release manifest, `0a3bf7cbc4b95e47571976e282c01ef819cbecd4feb26786650e58155c744fd4`. All four disposable server images are pinned by registry digest in the test harness. These pins identify the tested inputs. Verification of the upstream build processes and base-image supply chains remains open. [Apple release manifest](https://api.github.com/repos/apple/foundationdb/releases/tags/7.4.8) · [Fixture image pins](../tests/database_fixtures.py)

## HTTP application fixtures

Aperture selected these components on 2026-12-04 for local hosting qualification. The gateway continues to ship its existing Rust dependency graph. Operators supply their site releases. The fixture builds use Microsoft's .NET images on MCR and Docker Official Images for Debian, Python, Ruby and Node.js. The recipe pins each image by registry digest. The runtime matrix records the versions served. [Image build recipe](../demo/apps/Dockerfile) · [Microsoft image sources](https://github.com/dotnet/dotnet-docker) · [Docker Official Images](https://docs.docker.com/trusted-content/official-images/) · [Tested versions](http-applications.md#tested-sites)

| Site stack | Project and distribution evidence |
| --- | --- |
| ASP.NET Core and Kestrel | Microsoft publishes the SDK and shared runtime images. The fixture builds against the included shared framework. [ASP.NET Core](https://github.com/dotnet/aspnetcore) · [Project file](../demo/apps/dotnet/Site.csproj) |
| Django and Gunicorn | The Django Software Foundation supports Django and discloses its corporate members. Gunicorn has separate maintainers. The fixture pins the four Python distributions from PyPI. [Django Foundation](https://www.djangoproject.com/foundation/) · [Gunicorn](https://gunicorn.org/) · [Package pins](../demo/apps/django/requirements.txt) |
| Rails and Puma | The Rails Foundation lists its members and sponsor activities. Rails and Puma maintain separate source and release projects. Bundler resolves the Rack stack from RubyGems. [Rails Foundation](https://rubyonrails.org/foundation) · [Puma](https://puma.io/) · [Gem lock](../demo/apps/rails/Gemfile.lock) |
| Node.js and Express | The Node.js governance and Express community pages identify their technical leadership. npm verifies package integrities from the fixture lock. [Node.js governance](https://nodejs.org/en/about/governance) · [Express project](https://expressjs.com/en/resources/community/) · [npm lock](../demo/apps/node/package-lock.json) |
| Go and chi | The Go project maintains the compiler and standard HTTP server. The chi project publishes the router module. [Go project](https://go.dev/project) · [chi source](https://github.com/go-chi/chi) · [Module checksums](../demo/apps/go/go.sum) |
| Rust and Axum | The fixture reuses the gateway's pinned Rust toolchain and existing Tokio/Axum dependency resolution. [Axum source](https://github.com/tokio-rs/axum) · [Cargo lock](../Cargo.lock) |

The test decision identifies upstream projects, distribution channels and consumed versions. Beneficial control and sponsor rights, individual release permissions, transitive publisher reviews, native base-image SBOMs and signed build attestations remain open for a production distribution.

## WordPress and Magento fixtures

On 2026-12-04 Aperture selected the following components for the disposable publishing and storefront demos. The gateway adds no package dependencies for these sites. [Version matrix and scope](wordpress-magento.md) · [Image digests](../demo/cms/compose.yaml)

| Component | Release and distribution evidence |
| --- | --- |
| WordPress 7.1.5 | The WordPress core team publishes the application. The Docker Official Image packages it with PHP 8.4.28 and Apache 2.4.71. The fixture pins the complete image by registry digest. [Core team](https://make.wordpress.org/core/) · [Image source](https://github.com/docker-library/wordpress) |
| Magento Open Source 2.4.9 | Adobe's Magento project publishes the public core source. The build verifies the SHA-256 of the archive for commit `755e34dd689021c5165db9d35ecff74f7dc51527` and installs its upstream production dependency lock. PHP 8.5.13 and Composer 2.10.3 use digest-pinned official images. [Source and dependency lock](https://github.com/magento/magento2/blob/755e34dd689021c5165db9d35ecff74f7dc51527/composer.lock) · [Build recipe](../demo/cms/magento/Dockerfile) |
| MySQL 8.4.13 and OpenSearch 3.9.0 | Oracle develops MySQL. The OpenSearch Software Foundation supports the search project under the Linux Foundation. The fixtures pin the Docker Official MySQL image and the OpenSearch project image. [MySQL](https://www.mysql.com/about/) · [OpenSearch project](https://opensearch.org/about/) |
| Earthrise photograph | NASA Image and Video Library, Apollo 8 image AS08-14-2383. The demo includes the 1280-pixel JPEG with SHA-256 `4326e44ea3266c7dd28a65f17117290ca16000f2a719af32b8c79b0e36e8c058`. [NASA record](https://images.nasa.gov/details/as08-14-2383) · [Source JPEG](https://images-assets.nasa.gov/image/as08-14-2383/as08-14-2383~medium.jpg) |

The Magento build installs native extension build dependencies from the base distribution's Debian repositories. Exact Debian package revisions, builder attestations, transitive publishers, sponsor rights and beneficial control require further review before distributing a production image.
