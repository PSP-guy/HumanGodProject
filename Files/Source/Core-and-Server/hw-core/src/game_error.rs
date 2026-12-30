//! Refusals the original game knows. The client shows its own message for each code.

use thiserror::Error;

/// Raised inside a transaction, so a refused request changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum GameError {
    #[error("not enough gold")]
    NotEnoughGold = -203003,
    #[error("not enough cash")]
    NotEnoughCash = -203004,
    #[error("an amount is zero or negative")]
    InvalidValues = -203017,
    #[error("gold would exceed its limit")]
    TooMuchGold = -203018,
    #[error("free cash would exceed its limit")]
    TooMuchFreeCash = -203019,
    #[error("paid cash would exceed its limit")]
    TooMuchPaidCash = -203020,
    #[error("the game has no such item")]
    UnknownItem = -201006,
    #[error("an item count would exceed its limit")]
    TooManyItems = -204601,
    #[error("not enough of this item")]
    NotEnoughItems = -204613,
    #[error("this item cannot be used from the bag")]
    NotUsable = -204611,
    #[error("the box has nothing to give")]
    BrokenBox = -204630,
    #[error("the choices do not add up to the number of boxes")]
    WrongChoiceCount = -204632,
    #[error("the box has no such choice")]
    UnknownBoxSlot = -204633,
    #[error("too many boxes at once")]
    TooManyBoxes = -204642,
    #[error("the game has no such hero")]
    UnknownHeroId = -201001,
    #[error("the hero does not join in the tutorial")]
    NoTutorialHero = -206305,
    #[error("the game has no such weapon")]
    UnknownWeapon = -201036,
    #[error("the game has no such accessory")]
    UnknownAccessory = -201107,
    #[error("the game has no such lobby")]
    UnknownLobby = -201100,
    #[error("this lobby is already owned")]
    LobbyOwned = -215007,
    #[error("the game has no such shop")]
    UnknownShop = -201044,
    #[error("the game has no such shop item")]
    UnknownShopItem = -201045,
    #[error("the game has no such limited shop item")]
    UnknownLimitedShopItem = -201065,
    #[error("the shop has no such slot")]
    UnknownShopSlot = -204701,
    #[error("the purchase limit is reached")]
    ShopLimitReached = -204703,
    #[error("the shop cannot be refreshed again today")]
    ShopRefreshLimitReached = -204704,
    #[error("this shop cannot be refreshed")]
    ShopCannotRefresh = -204707,
    #[error("this offer is not available")]
    ShopNotActive = -204714,
    #[error("the purchase count is not possible")]
    InvalidBuyCount = -204717,
    #[error("the purchase was never started or is already finished")]
    UnknownPurchase = -220001,
    #[error("the purchase limit of this pack is reached")]
    PackLimitReached = -220041,
    #[error("no membership reward is ready")]
    NoMembershipReward = -220033,
    #[error("the season pass is already bought")]
    SeasonPassOwned = -223005,
    #[error("no such hero in this save")]
    UnknownHero = -203001,
    #[error("this hero cannot use the item")]
    WrongHeroForItem = -204610,
    #[error("this item is for something else")]
    WrongItemKind = -204612,
    #[error("the hero cannot gain more experience now")]
    FullExp = -204617,
    #[error("the hero already knows this skill")]
    SkillKnown = -204619,
    #[error("this hero cannot learn the skill")]
    CannotLearnSkill = -204625,
    #[error("the protagonist gains experience in battles only")]
    ProtagonistExp = -204626,
    #[error("the game has no such post")]
    UnknownBoard = -201010,
    #[error("the game has no such chat")]
    UnknownChat = -201012,
    #[error("the post has not appeared yet")]
    BoardNotStarted = -213011,
    #[error("the player cannot write this comment")]
    WrongComment = -213010,
    #[error("this chat or post does not start the event")]
    WrongFriendshipEvent = -213035,
    #[error("the chat or post of the event has not appeared yet")]
    FriendshipEventNotStarted = -213036,
    #[error("the event is over")]
    FriendshipEventOver = -213037,
    #[error("the friendship cannot rise before the next event")]
    FriendshipFull = -213050,
    #[error("the oil still works")]
    OilActive = -204643,
    #[error("the friendship is too low for the oil")]
    OilNeedsFriendship = -204644,
    #[error("the hero has reached the last class")]
    LastClass = -206021,
    #[error("the hero level is too low")]
    HeroLevelTooLow = -206022,
    #[error("the hero rarity is too low")]
    HeroRarityTooLow = -206026,
    #[error("the protagonist changes classes in another way")]
    ProtagonistClass = -206027,
    #[error("this class is not the next one of the hero")]
    WrongClass = -206030,
    #[error("a skill must reach a higher level first")]
    ClassNeedsSkill = -206032,
    #[error("only mercenaries can retire")]
    NotMercenary = -206033,
    #[error("a hero with a costume cannot retire")]
    RetireWithSkin = -206034,
    #[error("none or too many heroes to retire")]
    WrongRetireCount = -206037,
    #[error("the hero does not know this skill")]
    SkillUnknown = -206061,
    #[error("the skill cannot reach this level")]
    WrongSkillLevel = -206062,
    #[error("a hero has no such trait place")]
    WrongTraitPlace = -206101,
    #[error("this item does not remove traits")]
    WrongTraitDeleteItem = -206102,
    #[error("this item does not move traits")]
    WrongTraitTransferItem = -206103,
    #[error("traits move between two different places")]
    WrongTraitHeroes = -206105,
    #[error("the trait cannot be put there")]
    WrongTraitTarget = -206107,
    #[error("the trait is not there")]
    TraitMissing = -206109,
    #[error("the hero has the highest rarity")]
    MaxRarity = -206201,
    #[error("not enough shards")]
    NotEnoughShards = -206203,
    #[error("more shards than needed")]
    TooManyShards = -206206,
    #[error("this item does not raise the rarity")]
    WrongShard = -206207,
    #[error("the hero is locked")]
    HeroLocked = -206502,
    #[error("this hero has no weapon skin slot")]
    NoSkinSlot = -206601,
    #[error("the weapon skin slot is already open")]
    SkinSlotOpen = -206602,
    #[error("this item does not open the weapon skin slot")]
    WrongSkinSlotItem = -206603,
    #[error("the weapon skin slot is closed")]
    SkinSlotClosed = -206604,
    #[error("the body size of this costume is fixed")]
    BodySizeFixed = -206701,
    #[error("there is no such body size")]
    WrongBodySize = -206703,
    #[error("the hero cannot become this demigod")]
    WrongDemiGod = -206801,
    #[error("the hero is this demigod already")]
    SameDemiGod = -206802,
    #[error("this item does not work for the demigod")]
    WrongDemiGodItem = -206803,
    #[error("the hero is no demigod")]
    NoDemiGod = -206804,
    #[error("a new demigod skill waits for a decision")]
    DemiGodSkillPending = -206805,
    #[error("no new demigod skill waits for a decision")]
    NoDemiGodSkill = -206806,
    #[error("another demigod skill waits for a decision")]
    OtherDemiGodSkill = -206807,
    #[error("this hero wears no accessories")]
    HeroWithoutAccessories = -206901,
    #[error("the accessory cannot be worn like this")]
    WrongAccessory = -206903,
    #[error("too many accessories")]
    TooManyAccessories = -206904,
    #[error("the accessories cost too much together")]
    AccessoryCost = -206905,
    #[error("no free accessory of this kind is left")]
    NoFreeAccessory = -206906,
    #[error("there is no such equipment slot")]
    WrongGearSlot = -210002,
    #[error("the equipment has reached its highest level")]
    GearMaxLevel = -210004,
    #[error("somebody wears this")]
    GearWorn = -210007,
    #[error("the hero cannot wear this there")]
    GearDoesNotFit = -210008,
    #[error("the hero does not wear this")]
    GearNotWorn = -210009,
    #[error("no such equipment in this save")]
    UnknownGear = -210014,
    #[error("the request names no equipment")]
    NoGear = -210015,
    #[error("this material does not work here")]
    WrongGearMaterial = -210017,
    #[error("this option cannot be rolled again")]
    WrongOptionSlot = -210018,
    #[error("this item does not roll options")]
    WrongRerollItem = -210021,
    #[error("no new option waits for a decision")]
    NoRerolledOption = -210023,
    #[error("a new option waits for a decision")]
    RerollPending = -210024,
    #[error("this weapon has no skill")]
    WeaponWithoutSkill = -210026,
    #[error("the protagonist wears equipment through the party")]
    ProtagonistGear = -210027,
    #[error("the equipment is locked")]
    GearLocked = -210029,
    #[error("the item does not work at this level")]
    WrongGearLevel = -210031,
    #[error("the ticket would not raise the level")]
    TicketLevelReached = -210032,
    #[error("the ticket is for another grade")]
    TicketGrade = -210033,
    #[error("the bag cannot grow any more")]
    BagFull = -214001,
    #[error("this bag cannot grow")]
    WrongBag = -214002,
    #[error("there is no such god road")]
    UnknownGodRoad = -223101,
    #[error("this is not the next level of the god road")]
    WrongGodRoadLevel = -223102,
    #[error("every god road must be open first")]
    GodRoadClosed = -223103,
    #[error("this item does not work for the god road")]
    WrongGodRoadItem = -223104,
    #[error("the god road has nothing to give back")]
    GodRoadEmpty = -223106,
    #[error("no traits to take apart")]
    NoTraits = -223401,
    #[error("there is no such trait")]
    UnknownTrait = -223402,
    #[error("the trait points would exceed their limit")]
    TooManyTraitPoints = -223403,
    #[error("not enough of this trait")]
    NotEnoughTraits = -223404,
    #[error("this many traits cannot be made")]
    WrongTraitCount = -223405,
    #[error("not enough trait points")]
    NotEnoughTraitPoints = -223406,
    #[error("a trait is named twice")]
    RepeatedTrait = -223414,
    #[error("there is no such party")]
    UnknownParty = -202106,
    #[error("no more parties fit")]
    TooManyParties = -206401,
    #[error("the protagonist must be in the party")]
    PartyWithoutProtagonist = -206402,
    #[error("the party name is too long")]
    PartyNameTooLong = -206404,
    #[error("a hero is in the party twice")]
    RepeatedPartyHero = -206405,
    #[error("the party names a hero that the player does not own")]
    UnknownPartyHero = -206406,
    #[error("two heroes stand on the same place")]
    RepeatedPosition = -206409,
    #[error("the request changes nothing")]
    PartyUnchanged = -206410,
    #[error("there is no such place")]
    WrongPosition = -206411,
    #[error("this party cannot be used here")]
    WrongParty = -206413,
    #[error("a skill is used twice")]
    RepeatedPartySkill = -206415,
    #[error("this is no active skill of the protagonist")]
    NotAnActiveSkill = -206416,
    #[error("this is no passive skill of the protagonist")]
    NotAPassiveSkill = -206417,
    #[error("the protagonist needs a normal attack")]
    NoNormalAttack = -206418,
    #[error("passive skills must come from one tree")]
    MixedPassiveTrees = -206419,
    #[error("the protagonist does not know this skill")]
    UnknownPartySkill = -206420,
    #[error("the equipment does not fit this slot of the protagonist")]
    WrongPartyGearSlot = -206421,
    #[error("the protagonist does not own this equipment")]
    UnknownPartyGear = -206422,
    #[error("the game has no such stage")]
    UnknownStage = -201032,
    #[error("the game has no such boss")]
    UnknownBoss = -201016,
    #[error("the game has no such trait harvest")]
    UnknownHarvest = -201105,
    #[error("the game has no such dungeon")]
    UnknownDungeon = -201040,
    #[error("the dungeon has no such object")]
    UnknownDungeonObject = -201042,
    #[error("the game has no such banner")]
    UnknownBanner = -201035,
    #[error("the wait list has no such place")]
    WrongWaitingPlace = -206139,
    #[error("the banner is over")]
    BannerOver = -206140,
    #[error("the banner has not started")]
    BannerNotStarted = -206141,
    #[error("the gacha cannot be paid like that")]
    WrongGachaCost = -206142,
    #[error("this ticket is for something else")]
    WrongGachaTicket = -206143,
    #[error("the tutorial search is already done")]
    TutorialSearchDone = -206144,
    #[error("there is no such discount")]
    UnknownGachaDiscount = -206145,
    #[error("the wait list is empty")]
    WaitingListEmpty = -206156,
    #[error("the start dash is already used up")]
    DashDone = -206159,
    #[error("no more refreshes of the start dash today")]
    DashRefreshLimit = -206160,
    #[error("there is no room for another hero")]
    NoHeroSpace = -214003,
    #[error("a hero is in a dungeon")]
    HeroInDungeon = -206036,
    #[error("the dungeon has no rewards left")]
    DungeonFinished = -216001,
    #[error("this visit to the dungeon is over")]
    UnknownDungeonVisit = -216003,
    #[error("this object of the dungeon cannot be used like that")]
    WrongDungeonObject = -216005,
    #[error("not enough tickets")]
    NotEnoughTickets = -203015,
    #[error("another stage must be cleared first")]
    StageClosed = -204230,
    #[error("this battle does not exist or is already finished")]
    UnknownBattle = -204233,
    #[error("a hero is in the battle twice")]
    RepeatedBattleHero = -204238,
    #[error("the heroes cost too much together")]
    OverHeroCost = -204242,
    #[error("a hero cannot take part in this battle")]
    HeroNotAllowed = -204243,
    #[error("the battle was not won")]
    BattleNotWon = -204245,
    #[error("the battle is of another kind")]
    WrongStageKind = -204247,
    #[error("this is not a daily stage of today")]
    WrongDailyStage = -204248,
    #[error("this daily stage is already done")]
    DailyStageDone = -204249,
    #[error("the faith level is too low for the boss")]
    BossNeedsFaith = -204301,
    #[error("there is no such crack today")]
    WrongCrackRegion = -204321,
    #[error("this crack floor cannot be entered yet")]
    WrongCrackFloor = -204322,
    #[error("the faith level is too low for the crack")]
    CrackNeedsFaith = -204323,
    #[error("the battle has no such round")]
    UnknownRound = -204324,
    #[error("the boss must be beaten today first")]
    BossNotBeaten = -204329,
    #[error("this ticket is not for sale")]
    TicketNotForSale = -204719,
    #[error("no more tickets can be bought today")]
    TicketBuyLimit = -204720,
    #[error("no more tickets fit")]
    TooManyTickets = -204721,
    #[error("the wrong number of heroes for the trait harvest")]
    WrongGuardCount = -223407,
    #[error("a hero guards another harvest")]
    HeroGuardsElsewhere = -223408,
    #[error("a hero cannot guard the harvest")]
    HeroCannotGuard = -223409,
    #[error("the harvest must be recaptured first")]
    HarvestNotCaptured = -223410,
    #[error("the harvest is not finished yet")]
    HarvestNotReady = -223411,
    #[error("there is nothing to fight at this harvest")]
    NoHarvestBattle = -223413,
    #[error("the harvest is already guarded")]
    HarvestStarted = -223416,
    #[error("nobody guards the harvest")]
    HarvestNotStarted = -223417,
    #[error("too many mails in one request")]
    TooManyMails = -211001,
    #[error("the mail does not exist or has expired")]
    UnknownMail = -211002,
    #[error("the mail contents cannot be read")]
    BrokenMail = -211003,
    #[error("the achievement does not exist")]
    UnknownAchievement = -201021,
    #[error("the daily mission does not exist")]
    UnknownDailyMission = -201022,
    #[error("the weekly mission does not exist")]
    UnknownWeeklyMission = -201023,
    #[error("there is no such reward for daily points")]
    WrongDailyStep = -201024,
    #[error("there is no such reward for weekly points")]
    WrongWeeklyStep = -201025,
    #[error("the beginner goal does not exist")]
    UnknownBeginnerGoal = -201026,
    #[error("the special training does not exist")]
    UnknownTraining = -201096,
    #[error("the growth board does not exist or is over")]
    UnknownGrowthBoard = -201097,
    #[error("the growth board has no such cell")]
    UnknownGrowthCell = -201098,
    #[error("the growth board has no such line")]
    UnknownGrowthLine = -201099,
    #[error("this step is collected or does not exist")]
    WrongAchievementStep = -207002,
    #[error("the goal is not reached yet")]
    AchievementNotReached = -207003,
    #[error("all beginner goals are collected")]
    BeginnerGoalsDone = -207010,
    #[error("the beginner goal opens on a later day")]
    BeginnerGoalClosed = -207011,
    #[error("this is not the current group of beginner goals")]
    WrongBeginnerGroup = -207012,
    #[error("the daily goal is not reached yet")]
    MissingDailyPoints = -207101,
    #[error("the reward for daily points is already collected")]
    DailyStepPaid = -207103,
    #[error("the daily mission is already collected")]
    DailyMissionPaid = -207104,
    #[error("the weekly goal is not reached yet")]
    MissingWeeklyPoints = -207151,
    #[error("the reward for weekly points is already collected")]
    WeeklyStepPaid = -207153,
    #[error("the weekly mission is already collected")]
    WeeklyMissionPaid = -207154,
    #[error("the tribute needs at least a minute")]
    TributeTooEarly = -215001,
    #[error("there is no tribute")]
    NoTribute = -215002,
    #[error("no more tribute boosts today")]
    TributeBoostLimit = -215003,
    #[error("the review reward is already sent")]
    ReviewPaid = -215008,
    #[error("there is no such training reward")]
    TrainingLevelMax = -215501,
    #[error("the training reward is already collected")]
    WrongTrainingLevel = -215502,
    #[error("the training score is too low")]
    MissingTrainingScore = -215503,
    #[error("the attendance does not exist or is over")]
    AttendanceOver = -217002,
    #[error("the attendance reward is already collected")]
    AttendancePaid = -217005,
    #[error("the attendance has fewer days")]
    AttendanceDayMax = -217007,
    #[error("this day of the attendance has not come yet")]
    AttendanceTooEarly = -217008,
    #[error("the player is neither new nor returning")]
    NoWelcome = -217009,
    #[error("the season does not exist")]
    UnknownSeason = -223001,
    #[error("the season is not running")]
    SeasonOver = -223002,
    #[error("not enough points for the next level")]
    MissingPassPoints = -223003,
    #[error("the season pass is not for sale now")]
    PassSaleOver = -223004,
    #[error("the season pass is not bought")]
    PassNotBought = -223006,
    #[error("the season pass has no more levels")]
    PassFinished = -223007,
    #[error("the growth reward is already collected")]
    GrowthRewardPaid = -223201,
    #[error("the growth goal is not reached yet")]
    GrowthNotReached = -223202,
    #[error("the line is not complete")]
    GrowthLineOpen = -223203,
    #[error("the live event does not exist")]
    UnknownEvent = -208001,
    #[error("the event has no such achievement")]
    UnknownEventAchievement = -208002,
    #[error("the live event is over")]
    EventOver = -208003,
    #[error("this step of the event achievement cannot be collected")]
    WrongEventStep = -208004,
    #[error("the event goal is not reached yet")]
    MissingEventCount = -208005,
    #[error("the event shop is not open")]
    EventShopClosed = -208006,
    #[error("the hero has no battery left for this challenge")]
    ChallengeBattery = -208007,
    #[error("the challenge stage has no victory")]
    ChallengeNotWon = -208008,
    #[error("the challenge needs more points")]
    MissingChallengePoints = -208009,
    #[error("the challenge reward is already collected")]
    ChallengeRewardPaid = -208010,
    #[error("the challenge has no more rewards")]
    ChallengeRewardMax = -208012,
    #[error("the event stage opens on a later day")]
    EventStageNotToday = -208013,
    #[error("the challenge does not exist")]
    UnknownChallenge = -208014,
    #[error("the challenge stage has no such difficulty")]
    UnknownChallengeLevel = -208017,
    #[error("the event stage is not cleared yet")]
    EventStageNotCleared = -208018,
    #[error("the event stage cannot be skipped")]
    EventSweepOff = -208019,
    #[error("not enough event points")]
    MissingEventPoints = -208020,
    #[error("there is no reward for this number of event points")]
    WrongEventPoints = -208021,
    #[error("the reward for event points is already collected")]
    EventPointsPaid = -208022,
    #[error("the event mission is already collected")]
    EventMissionPaid = -208023,
    #[error("the defence battles need more completed goals")]
    MissingDefenceGoals = -208025,
    #[error("the reward of the defence battles is already collected")]
    DefenceRewardPaid = -208026,
    #[error("the defence battles have no more rewards")]
    DefenceRewardMax = -208028,
    #[error("the defence battles do not exist")]
    UnknownDefence = -208029,
    #[error("the defence battle has no such difficulty")]
    UnknownDefenceLevel = -208032,
    #[error("the defence battle does not exist")]
    UnknownDefenceStage = -208037,
    #[error("the event has no such stage")]
    UnknownEventStage = -201053,
    #[error("the event shop has no such offer")]
    UnknownEventOffer = -201061,
    #[error("the challenge has no such stage")]
    UnknownChallengeStage = -201063,
    #[error("the special operation shop does not exist")]
    UnknownStoryShop = -201068,
    #[error("this shop has no such limited item")]
    UnknownLimitedStoryItem = -201069,
    #[error("this shop has no such item")]
    UnknownStoryItem = -201070,
    #[error("the special operation does not exist")]
    UnknownStoryBattle = -201071,
    #[error("the special operation has no reward")]
    UnknownStoryReward = -201072,
    #[error("the total assault does not exist")]
    UnknownWar = -201080,
    #[error("the region does not exist")]
    UnknownWarRegion = -201081,
    #[error("the divine power does not exist")]
    UnknownDivinity = -201085,
    #[error("the mini game does not exist")]
    UnknownMiniGame = -201101,
    #[error("the mini game shop does not exist")]
    UnknownMiniGameShop = -201102,
    #[error("no total assault is running")]
    WarNotStarted = -216503,
    #[error("the region is already cleared")]
    WarRegionCleared = -216505,
    #[error("no region is being played")]
    WarRegionNotPlaying = -216507,
    #[error("there is no such assault reward")]
    WarLevelMax = -216508,
    #[error("the assault reward is already collected")]
    WrongWarLevel = -216510,
    #[error("not enough assault experience")]
    MissingWarExp = -216511,
    #[error("the region is not open yet")]
    WarRegionClosed = -216512,
    #[error("not enough divine points")]
    NotEnoughDivinePoints = -216516,
    #[error("the divine power is not ready yet")]
    DivinityCooldown = -216517,
    #[error("the party has no heroes")]
    UnknownWarParty = -216530,
    #[error("the hero still rests")]
    WarHeroResting = -216533,
    #[error("the hero cannot take part")]
    WrongWarHero = -216545,
    #[error("no reward is being collected")]
    NoStorySelected = -217501,
    #[error("no more boosts today")]
    StoryBoostLimit = -217502,
    #[error("nothing is collected yet")]
    NoStoryReward = -217504,
    #[error("the special operation is not cleared yet")]
    StoryNotCleared = -217505,
    #[error("this reward is already being collected")]
    StoryAlreadySelected = -217506,
    #[error("the faith level is too low")]
    StoryFaithTooLow = -217507,
    #[error("the limited item is sold out")]
    StoryItemLimit = -217508,
    #[error("the mini game has not started yet")]
    MiniGameNotStarted = -223301,
    #[error("the mini game shop is closed")]
    MiniGameShopClosed = -223303,
    #[error("the mini game reward cannot be collected")]
    WrongMiniGameReward = -223304,
    #[error("the mini game shop has no such place")]
    UnknownMiniGameOffer = -223312,
}

impl GameError {
    pub fn code(self) -> i32 {
        self as i32
    }
}
