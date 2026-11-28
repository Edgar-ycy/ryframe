//! 两次双角色封存的固定原账本与原始字节绑定。

pub(super) const ROLE_NAMES: [&str; 2] = ["api", "worker"];
pub(super) const ROLE_FILES: usize = 8;
pub(super) const ARCHIVE_FILES: usize = 6;

pub(super) struct FrozenRole {
    pub name: &'static str,
    pub operation: &'static str,
    pub members: usize,
    pub files: [&'static str; ROLE_FILES],
    pub archive: [&'static str; ARCHIVE_FILES],
}

pub(super) struct Terminal {
    pub finished: &'static str,
    pub finished_ns: u64,
    pub failure: &'static str,
    pub after: &'static str,
}

pub(super) struct Registration {
    pub attempt: u64,
    pub recovery: u64,
    pub prior: u64,
    pub prior_sha: &'static str,
    pub prior_status: &'static str,
    pub started: &'static str,
    pub terminal: Option<Terminal>,
    pub controller: &'static str,
    pub executable: &'static str,
    pub executable_bytes: u64,
    pub intent: &'static str,
    pub lineage: &'static str,
    pub before: &'static str,
    pub runtime: &'static str,
    pub first_error: Option<&'static str>,
    pub roles: &'static [FrozenRole; 2],
}

pub(super) const FIRST: Registration = Registration {
    attempt: 93,
    recovery: 94,
    prior: 92,
    prior_sha: "533b77a6734a1d297ac441698e8fdcfe9b819a57b0b54ef56670086657ca3115",
    prior_status: super::super::api_only::STATUS,
    started: "2026-11-27T19:49:42.408796+00:00",
    terminal: Some(Terminal {
        finished: "2026-11-27T21:57:37.418210+00:00",
        finished_ns: 1_795_816_657_418_210_000,
        failure: "1432c73b01c2a5b17cc5ef2a9eb90615b15bd0b55571bd12acee961a7fc562f7",
        after: "a0fb85e247d923d95ad1664bd5a058ca5036029642f020361a0127a78d56c932",
    }),
    controller: "d05f850cc8644f88e3ad63d38cf080c0dca2b251c23660861a64d621915e11c2",
    executable: "6482043cf60ee0ac7af3ac2c447579d4591136e5234e19ccd359f23d1dbbf5d9",
    executable_bytes: 76_070_400,
    intent: "678152de6864fb8ec9dc5979652763cae406f4df8e3f30493267e9987c7ed83b",
    lineage: "9e1f8c57ef6ab472776456d562f1e61274792be7aaee99abd0efd0ff8b1cc02b",
    before: "3914ed4cc6ae1215729185aac51e0af9594d99d38537dd23405c05fcc4e34375",
    runtime: "184f0a9bf14f534f7041d5c6f77d160e3b680b6e2b493c8e9e073521c40d043c",
    first_error: None,
    roles: &FIRST_ROLES,
};

pub(super) const SECOND: Registration = Registration {
    attempt: 95,
    recovery: 96,
    prior: 94,
    prior_sha: "5db1b54fd6ee3b7de5038bf64683fbcd0363be2b5309df203651e6224bb2e7d8",
    prior_status: super::STATUS,
    started: "2026-11-27T23:25:42.752557+00:00",
    terminal: Some(Terminal {
        finished: "2026-11-28T01:22:37.403354+00:00",
        finished_ns: 1795828957403354000,
        failure: "014fb41675463d5997488365de1d77d271beea843d4fcba8872cf8743f33450b",
        after: "3de0cd1fd07e507d544384c5829b65107bdd9bc3716d26870f3aa5f784d96dbb",
    }),
    controller: "1e861240582d66955b3e753703ac2feefcd205a81389e4cf1189b7a5739adcda",
    executable: "83b7905e335c23ea9c25a53fb68d80a2a6cbe33e98c3bb9e53789469d460ebcc",
    executable_bytes: 76_418_560,
    intent: "8932e2f5c319477cc3df1e638d9b05a6c1f6048ea4aacbc74a629d3ff744397f",
    lineage: "22080e93c1c79f2c68a7fedbbda498f3afe8fd0ded71307278e03b8e5b99e80f",
    before: "b8292b9c063d6acbc48e1fcfe79871b958efee55b5fa14227d33764a2fb93dd5",
    runtime: "de780fef996ee7098506fdf828d254c4be7d7c8632d666288aa6d28ffb665e16",
    first_error: Some("6d0c81262fa5f686bc574e73758beaaaab7b3520fc53bb27d9efdfa6453fb675"),
    roles: &SECOND_ROLES,
};
const FIRST_ROLES: [FrozenRole; 2] = [
    FrozenRole {
        name: "api",
        members: 4,
        operation: "16be4c12107444d9a9fecdc468c4cc2c",
        files: [
            "55bc077880a945e2bbdea32b70a034f9a80f35472184a97a033176a2c389c7d8",
            "27ad17072e931cfd7c5a3c4e69c8e9cc70041fc6844275647c088f3411caf26c",
            "e9628bfd904d26a6244f57a08e57f360016fe04a762534341af1ed4382b8cdd0",
            "09210bfea0258ba4917e9008efc28ea152713eca6bad8bf4f3c88015aa5a49ea",
            "152bdad0551b3faad6995e98a2a28cdd0de6ee973b5ea94ddf444e1a6a89afae",
            "b4601f0b0c22bc4a3563e04b44105a994118e57d965d1cb6a7781fb2489799f3",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "afec86226930594b07bc96d567bb93b6c9b8ac322058eb280f9a81eb6be40b93",
        ],
        archive: [
            "b60859855ca00cb7c1cdbe02325d7a92537d83e6fb7bdc43b6e0560afe5ba533",
            "aa80e45d731a8982d79e9811e9a9d0c22931fdb87923b450e3c3499dc09da8d4",
            "ff6c1672dfb1174e4da2eb8f6038646f2bb3bc86c7403476add97d0d927479f9",
            "090d3548b413b2c1a620a775d3f303928c270376681d45df225b3a97f98e594d",
            "58feb0d3d8e3b087aede3b0607bb27ea4f7acca460c2ea7427110487b0a79610",
            "e2fa4577892d2f76f53bd380d61d5a91bca5d8846c6a3847184ffd63b77c4fd4",
        ],
    },
    FrozenRole {
        name: "worker",
        members: 4,
        operation: "b783b8dfef6d4f0b86509873725c5eb6",
        files: [
            "222b25bdcd69fcf32f09af8f0c02499d666351567d6163940e629dd972b58042",
            "d787179713f8678453c1cc56336ed39b4ac3eae1719c8287fee210b55be917aa",
            "4fff1784fae43df23bc329bc04eec493a6a61b6d4350912ab0d6e59385dd2bc9",
            "cb4c09ee79dba9ddd687fe6a0237233c0f8a6a4235d06962935d69c79d531490",
            "37f448423f0c3572943b36a0e7e00031b3151d8444a756854d35d9087f5c0f5a",
            "4a09ea81f36b3790239b6648d8a9495414f639b722eaadf9495aea1c36d54ca8",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "e150203d75b8be192797fef7f00369cdf7321407bd6b7d233c8b0f7626a3a943",
        ],
        archive: [
            "94ad49324aafffb05078e027bbf5071d85e6b2ee73f2900711c5ed48bb73bbb9",
            "3d1e5d7fce21a6868067a838a33ac8258c431a3667e3a53377cfd01f5feb0612",
            "8a3c192b51fc5829186d58a6e308f3d33a3672e5c0f3bf133aa761cbe0d5ee71",
            "357545217a7136a4c87719140f44ce0ed1e974c9e6f13d1824601b7dfc0ff752",
            "9b483c25b30eb0370703ba74b63abf095d347128fb31a53e25579d8f100612e6",
            "4e18c48be474873539365a3c7b8069c05aaf4670b4ca0610ac4d0081bba21c1d",
        ],
    },
];
const SECOND_ROLES: [FrozenRole; 2] = [
    FrozenRole {
        name: "api",
        members: 3,
        operation: "1cb68df36b7a4fcab686d3a2b0d82b31",
        files: [
            "83d0eead6be5681df7b12cb783058fcb265caae4bf30b68391e9b9530ab3b347",
            "42816b90c2cd8e9e6336184bbed441600025fa6e9da6ddadf8ea690b17d0dc79",
            "3af98abd916a820c63e721e0cb504b02b0f09406c542163f68ce605df0aa876b",
            "4a3ac9cdfc58d8fb1bda79336d0f722af4672c2c1172f817caeaa02401b399f3",
            "7cd0f07df249c937a0ef0ab579bcb9955bd32e966c9d26f1ebca4147de152756",
            "614ee27a009f761edff015eff0f0bd8e75f677106a76e06bad63803ab18eb83a",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "af16b7ee60b4aee3730b94cbe4b345f7a37284091d2fdca1bcb4bd4e2d7e545b",
        ],
        archive: [
            "742cd2eeb0e139e85adbbebc76ef9c746f2516f2f2d577058dec1286d42f97e1",
            "40a25a67022d5dd71b39e8df0b2d62ce9415e854ff1fef7377bf824aca2089be",
            "2eb48579a02671e3936b61b0d0523aeb9bc3de186cf58f1c7545f0b7d3da3660",
            "0ddff34a68307b3309d60a81ca81cdf846b788abc769421a4bd41da8c5b9acfc",
            "64b6e977f2b5a1d8d7d3ab8f6c254e501a601aad4ddc4d14b891c332345adfc7",
            "0f8f5ac000d58880b9f7fc8e34676efa84b4166c77eb495323835a60c2808ef1",
        ],
    },
    FrozenRole {
        name: "worker",
        members: 4,
        operation: "5e45dbc6ef544d108fb63a94f0cc0c54",
        files: [
            "d18a46e5bd16e3d06e5aa7e7971881228a39d1c752f9d1205f36112862866e0e",
            "f74f2ed239a21da458d7d34673e5edfd6313dacb522435d76318ad029af4b4e0",
            "6762e490125d27b8e3e2eee4fbc9315a520dddc2e7a546ffaabc9bae4c6ec050",
            "e38caab7dcb63e588e2fe4da33c48fd772b1e7a43ad86c553a0624d9f37d59cb",
            "f39a0e3dc022b2117e352c808c7c821edd9edc0ceebbf1547265960ce251a60b",
            "79d258f1b63df632c15b18d868897e84fccb6714c366d4849af3ebb340dd2eb2",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "b8a063cd86303d0f3b1142c1c4d540cb3854a398677714526049d299cabc03a4",
        ],
        archive: [
            "feacb262513a05ef2f70ea7f97437716b694fd3d347edc0ddeee9af022549f65",
            "99074d38ed8c2d88a95786660d0fa67f8d4f95c83f2b8fbc8423d98fc73e88ef",
            "6bd79af7dea6fb32974a92cadf762fc9ec76865094373eb81b60dc87bd6ce2a6",
            "5095ead62d3401251c985d8d95373a968a982b2c964b0c4abb8ed34a4a1c18a3",
            "7070573aa21cfb360c9cf7bebfbd3dd532286270cbb99ffc9cebd40921a8b444",
            "1c414f181e3e24aced2f87ef9d30d052bf96e3a5dcd1e1fe67a2c97e00f52783",
        ],
    },
];
