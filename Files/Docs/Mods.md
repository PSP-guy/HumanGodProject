# Mod 说明书

**装别人的 Mod**：打开 Mod 页，点“导入 Mod”选择 `.zip` / `.7z` / `.rar` 压缩包（不用解压），或点“导入文件夹”选择已经解压好的目录，导入后自动打开。如果想装 GameBanana 上的 HWMI 换装 Mod，先点顶部“导入 HWMI”导入一次工具包，之后换装 Mod 同样直接点“导入 Mod”或“导入文件夹”即可。

**给别人自己的 Mod**：打包成 `.zip`、`.7z` 或 `.rar` 都可以（推荐 `.zip`）。文件夹直接压缩、只压缩里面的东西、一个压缩包放几个 Mod 都可以。不能设置压缩包密码（加密或分卷包请先手动解压后再点“导入文件夹”导入）。名字（`name`）或文件夹名相同就当作同一个 Mod 的新版本：旧的移到 `mods_replaced`，只留最近的一份。发出去之前先删掉自己的备份文件夹。

**自己做 Mod 时**：一个 Mod 就是一个文件夹。把它放进启动器旁边的 `mods` 文件夹（Mod 页面有“打开 Mod 文件夹”按钮），点“重新读取”，再打开开关。Mod 带来的角色、武器、道具和服装只在 Mod 页面里的几个子页加入、领取和修改；启动器原来的页面和一键功能都不会碰它们。游戏自己的文件不会被修改，关掉 Mod 就恢复原样。

## 能做什么

| 类型 | 写在哪里 | 状态 |
|---|---|---|
| 替换现有服装的贴图 | `overrides/`（format 1 为 `pictures/`） | 真机确认 |
| 替换图标、头像 | `overrides/`（format 1 为 `pictures/`） | 真机确认 |
| 修改文字 | `texts` | 真机确认 |
| 独立新服装 | `costumes` + `costumes/<编号>/` | 真机确认 |
| 独立新角色 | `heroes` + `heroes/<编号>/` | 真机确认：列表、资料页、技能、特性、外观、战斗 |
| 轻语聊 | `chats/<编号>.txt` | 新角色和原有角色都真机确认 |
| 好感度剧情 | `stories/<编号>.txt` | 新角色真机确认：背景、表情、动作、选项，聊完自动播放 |
| 轻语 Plus 帖子 | `posts/<编号>.txt` | 新角色真机确认：图片、标签、点赞、评论、玩家回复 |
| 大厅触摸、等待、进入时的反应 | 角色的 `lobby` | 真机确认：按好感度换台词 |
| 图鉴、个人档案 | 角色的 `profile` | 真机确认 |
| 独立新武器、圣痕 | `gear` | 真机确认：名字、图标；圣痕还有套装效果文字 |
| 独立新道具 | `items` | 真机确认 |
| 修改或增加游戏数据（数值、技能） | `tables` | 真机确认 |
| 替换语音、音乐 | `overrides/`，只收 WAV（format 1 为 `sounds/`） | 大厅音乐真机确认 |
| 用 Unity 做的模型、动作 | `bundles/` | 武器模型、待机动作、整个角色的模型、战斗动作、特效和镜头都真机确认 |

现成的例子在 `Files/Source/Resources/hw-mods/samples`：`new-guard`（新护卫、武器、三段聊天和一段剧情）、`text-change`（改文字）和 `training-dummy`（把一关变成测试木桩，试技能用）。复制到 `mods` 文件夹就能用。

## 文件夹（`format: 2`）

```
我的Mod/
  mod.json              必须有，UTF-8 编码，写 "format": 2
  cover.png             启动器里的封面，可以没有
  assets/               Mod 自有的新图片（PNG、JPG 或 WebP，可分任意子目录；永远不会覆盖原版游戏图片）
  overrides/            显式替换游戏原版的图片或声音（WAV），文件名必须存在于游戏原版
  costumes/60008/       新服装的立绘：face.png、party.png、full.png（不写模板角色名）
  heroes/9001/          新角色的立绘、结晶图标与语音：face.png、party.png、full.png、crystal.png、voices/*.wav
  scripts/              合写多段聊天、剧情和帖子（也可以分开放 chats/、stories/、posts/）
  bundles/              Unity 做的模型、特效和动作文件
```

> 兼容说明：旧版 `"format": 1`（使用 `pictures/`、`sounds/` 及模板角色文件名）仍向下兼容；新 Mod 一律推荐 `"format": 2`，把自有素材（`assets/`）与原版覆盖（`overrides/`）彻底分开。

最简单的 `mod.json`：

```json
{ "format": 2, "name": "我的 Mod", "version": "1.0", "author": "名字", "description": "一句介绍" }
```

所有名字和文字可以写一句（所有语言共用），也可以分语言写：`{ "ChineseSimplified": "你好", "English": "Hello" }`。

## 编号

存档靠编号认东西，所以发布以后不要改编号。两个 Mod 用了同一个编号就不能一起开。

| 内容 | 范围 |
|---|---|
| 角色 | 9000 – 9999 |
| 服装 | 60000 – 65000 |
| 武器、圣痕 | 900000 – 999999 |
| 道具 | 900000 – 999999 |
| 技能 | 900000 – 999999 |
| 职业 | 230 – 255（游戏只给职业留了这么大的位置） |
| 聊天、剧情、帖子（各算各的） | 20000 – 59999 |

## 新服装、新武器、新道具

每样东西都以游戏里已有的一样为模板（`like`），没写的部分全部照模板。`set` 可以改任意数据列。

```json
"costumes": [ { "id": 60008, "like": 8, "name": "新衣服", "gift": 960008, "story": "礼物的介绍" } ],
"gear": [ { "id": 900014, "like": 201501, "name": "新武器", "story": "故事", "icon": "my_sword" } ],
"items": [ { "id": 900001, "like": 66, "name": "新道具", "text": "用途", "story": "故事", "icon": "my_item" } ]
```

`icon` 是 `assets/` 里的图片名，或者游戏里已有的图标名（`format: 1` 从 `pictures/` 读取）。用自己的图片时，武器详情页的大图也用它；要用别的大图，就写 `"picture": "my_sword_big"`，规则和 `icon` 一样。原版武器的小图标是 128×128，只画握把那一段；大图是 1024×1024 透明底，整把武器竖着，稍微向右倾斜，尖端朝上。

**服装的礼物**：写了 `gift`（一个没人用的道具编号），这件服装就有一件可以赠送的道具，和原版一样：送给她才解锁，好感度加 100。道具的名字和图标用服装自己的，`story` 是道具的介绍，可以不写。启动器把它放在 Mod 页的“发送物品”里，按“服装”分组。不写 `gift` 的服装一开始就能穿。已经穿过的服装不会被收回。

武器还可以：

- **有自己的模型**：在 `set` 里给模型起一个新名字，再在 `bundles` 里写清楚它在哪个文件里（见“用 Unity 做模型和动作”）：`"set": { "InheritanceModelingFileName": "MyMod_Sword" }`，`"bundles": { "my.bundle": { "MyMod_Sword": "MySword" } }`。
- **当专属武器**：写 `"hero": 9001`，启动器就把它当作这名角色的专属武器。武器的技能写在角色的 `skills` 里，用一把专属武器的技能当模板；再用 `tables` 在 `EquipSpecialEffectInfo` 里加一行，最后在 `set` 里写 `InheritanceSpecialEffectID`（谁拿都有）和 `InheritanceSpecialEffectIDSecend`（只有本人有）。
- **只当外观**：写 `"look_of": 9001`（这名角色的编号），它就只带原版武器外观的特性「闪闪发亮」，没有战斗效果；启动器把它放在“外观 → 武器”，搜索这名角色时在“武器外形”那一组。原版的武器外观（沐瑛英「鲜血染红的玫瑰」、优伊「黑色心脏的愤怒」）就是这样做的。专属武器写 `hero`，外观写 `look_of`。

## 新角色

```json
"heroes": [ {
  "id": 9001, "like": 17, "costume": 60100, "name": "名字",
  "title": "称号", "story": "介绍", "message": "签名",
  "greetings": ["放在大厅时说的话", "可以写很多句"],
  "profile": { "Age": "20", "Hometown": "某地" },
  "likes": [4001], "loves": [4002],
  "set": { "BattlePower": 1400 }
} ]
```

`costume` 是初始服装的编号，要自己选一个没人用的。这名角色还有别的服装时，初始服装的编号要最小：没换过衣服的人，游戏给她穿编号最小的那件。

| | 内容 |
|---|---|
| 必须写 | 编号、模板、初始服装编号、名字 |
| 不写就用模板的 | 模型、贴图、图标、动作、职业、技能、特性、数值、语音、升级材料、喜欢的礼物、称号和介绍、大厅里的话 |
| 不写就没有，也不会报错 | 轻语聊、轻语 Plus 帖子、好感度剧情、专属武器、半神技能、大厅触摸（见“新角色在大厅的反应”） |
| 现在还不支持 | 按摩和寝室互动 |

**固有特性**：写在护卫的 `set` 里：`HeroInbornTraitIDFate`（个人）、`HeroInbornTraitIDTribe`（种族）、`HeroInbornTraitIDClass`（专精）。`"friendship_traits": [一级, 二级, 三级, 四级, 五级]` 是好感度特性，不写就是模板的。新特性的编号最大 65535。特性页按特性自己的 `TraitOrigin` 和 `traitTags` 决定放哪一格：5 个人、2 种族、3 专精、4 好感度；两个写成一样会抢同一格。

**初始职业**：`set` 里的 `HeroInbornClassHold`，3 就是天生三级职业，职业页的路线图由启动器自动做。

**菜单里的机位**：游戏给每位护卫单独调过镜头，新角色用的是模板的。站姿和模板不同，看起来就会侧着身子。`"views": {"Info": 0, "Formation_Info": 0, "BattleChara_Info": 0}` 让镜头绕着她转到正面，数字是偏离正面的度数。`Info` 管护卫资料、饰品和图鉴，`Formation_Info` 是编队，`BattleChara_Info` 是战斗中的资料，`EquipInfo` 是装备。

没有配升级聊天的角色，好感度积分满了会自动升级。不会出现在抽卡里。

### 图鉴

`profile` 里能写的：`Age` 年龄、`BirthDay` 生日、`Height` 身高、`ThreeSize` 三围、`Tribe` 种族、`Hometown` 出身、`BgStory` 背景故事（原版约 200 到 400 字）。没写的会显示模板角色的内容，所以不知道的也要写，例如“保密”。

`account` 是她在轻语聊和轻语 Plus 里的账号名，例如 `"account": "Igawa_Asagi"`；不写就用 `file`。

### 头像与未来结晶

放在 `heroes/<编号>/`，服装的放在 `costumes/<编号>/`。**`format: 2` 使用固定语义槽位名，不再写模板角色的名字**（如需极端情况覆盖原版材质贴图，放进 `overrides/` 子目录）。**比例不对就会被拉变形**：

| 文件名 | 大小 | 画什么 | 用在哪里 |
|---|---|---|---|
| `face.png` | 400×400 正方形 | 头和肩膀，脸占一半左右 | 列表、战斗、聊天的头像 |
| `party.png` | 280×672 竖长 | 头顶到大腿 | 编队 |
| `full.png` | 正方形，原版 2048×2048 | 全身立绘，透明底 | 资料页、服装、UP 池立绘 |
| `crystal.png` | 128×128 透明底 PNG | 专属未来结晶（仅 `heroes/<编号>/` 可选） | 护卫专属未来结晶道具（`900000 + 角色编号`）；不放时回退到头像 |

如需和谐版变体，可额外放 `face_non_adult.png`、`party_non_adult.png`、`full_non_adult.png`。旧版 `format: 1` 的模板名写法（如 `UI_Icon_Hero_Pantheri_N01.png`）与 `pictures/ItemIcon_RaiseMaterial_Hero_<file>FutureCrystal.png` 仍兼容。

## 轻语聊

一段聊天一个文本文件，文件名就是编号。空行前面是设置，后面是内容。

```
hero: 9001
level: 1
gold: 1000

人神大人，你好！
> 欢迎！
  谢谢，真高兴。
> 你是谁？
  我是新来的。
以后请多关照。
```

| 写法 | 意思 |
|---|---|
| 普通一行 | 护卫说的话 |
| `> 内容` | 玩家的选项。连着写几行就是几个选项，最多 3 个 |
| 选项下面空两格的行 | 只有选了它才出现，之后回到没有空格的部分 |
| `@1 内容` | 玩家直接说的话。换成别的编号，就是那位护卫说的 |
| `* 内容` | 聊天室的提示 |
| `[图片名]` | 发一张图片：`assets/` 里的（`format: 1` 为 `pictures/`），或者原版聊天里有的（名字像 `Kalina_Friendship_ChattingImage_001`）。自己的图片用 PNG 或 JPG，横的 1024×576 就很清楚 |

设置：

| 名称 | 意思 |
|---|---|
| `hero` | 必须写，在哪位护卫的私聊里。没有写 `@编号` 的话都是这位说的 |
| `about` | 这段聊天算在哪位护卫身上：有了这位才会出现，奖励和升级也给这位。不写就是 `hero` 自己。原版里新护卫多半由妍彩英在她的私聊里介绍，写法是 `hero: 7` 加 `about: 9001` |
| `points` | 好感度积分达到这个数才出现 |
| `after` | 在同一个 Mod 的这段聊天之后出现 |
| `keyword` | 玩家选这个关键词时开始 |
| `level` | 聊完后好感度升到几级。只要写了，游戏就会弹出升级画面，所以好感度已经够高的护卫不要写 |
| `gold` | 聊完后给的金币 |
| `story` | 聊完以后播放这个编号的剧情，见「好感度剧情」 |
| `summary` | 奖励画面上“故事”下面的一句话，不写就用聊天的最后一句 |

`points` 和 `after` 最多写一个；都不写就马上出现（`keyword` 可单独写，也可搭配 `after` 或 `points` 控制解锁时机）。一段聊天最多 120 句。

原有护卫的聊天室里如果还有没聊完的官方聊天，要先聊完才轮到 Mod 的。

### 怎么写一段好的聊天

给要写剧情的人（或 AI）：

1. **先读设定，再动笔。** 只写原作里有的事实；没有的就不写，或者让角色回避。不要编生日、身高、家人。
2. **一个气泡一句话。** 一行最多 18 个字（标点也算）。刚好 19 个字最难看，最后的句号会单独掉到第二行；长的拆成几条。停顿单独写一行“……”。
3. **选项是玩家的话**，短，最多三个，语气要有区别：关心的、开玩笑的、认真的。每个选项下面写一到两句专门的回答，然后回到同一条主线。
4. **每段只讲一件事**，最后一句要能收住，它也会出现在奖励画面的“故事”下面（也可以用 `summary` 另写）。
5. **升级的节奏**：好感度 1 到 5 级的升级聊天，`points` 用 0、200、600、1200、2000。升级聊天讲关系的变化，中间用 `after` 接一段轻松的日常。
6. 照片放在开头或转折处，一段最多一张。

`Files/Source/Resources/mod-conversion/as/words.py` 里有阿莎姬的十段，可以照着写。

## 好感度剧情

想让别的 AI 写剧情，直接用 `Story_Script_Guide.md`：里面有写给你的步骤和一段可以整段复制给 AI 的说明。原版剧情已经按同样的格式导出在 `Files/Runtime/story_reference/`，可以给 AI 当参考（重新导出用 `mod-conversion/as/inspection/export_story_reference.py`）。

聊完一段聊天以后，可以接一段有画面的剧情：背景、站着的护卫、表情、动作、音乐和选项。放完才发奖励和升级。

剧情是 `stories/` 里的一个 UTF-8 文本，文件名就是编号（20000 到 59999，和聊天各算各的，所以同一个编号最好记）。在聊天的开头写 `story: 编号`，这段聊天结束以后就会播放它。

```text
hero: 9001
background: Dialogue_BG_ScreenShot_Lobby_Main_001
music: BGM_Dayoff

* 旁白：没有人说的话。
{Smile_001} 主角护卫说的话，前面可以带表情。
{SmallSmile Smile_Smiling_001} 表情和动作可以一起写。
> 一个选项
  只有选了它才会看到的话。
> 另一个选项
两边都会看到的话。
[place: 17 left]
@17 另一位护卫说的话。
@店员 没有出场的人说的话，@ 后面写名字。
[background: my_picture]
* 换了地方。
```

开头的设置：

| 写法 | 意思 |
|---|---|
| `hero` | 必须写。不加 `@` 的话都是这位护卫说的，开场时站在中间 |
| `background` | 必须写。`assets/` 里的图片名（`format: 1` 为 `pictures/`），或者游戏里的背景名 |
| `music` | 开场音乐，可以不写 |

中间单独一行的场面变化，从下一句话开始生效：

| 写法 | 意思 |
|---|---|
| `[background: 名字]` | 换背景 |
| `[music: 名字]`、`[music:]` | 换音乐、停止音乐 |
| `[place: 编号 位置]` | 让护卫出场或者换位置。位置从左到右是 `left4 left3 left2 left center right right2 right3 right4`，不写就是 `center` |
| `[leave: 编号]` | 让护卫离场。想先放旁白再让人出场，就把它写在第一行 |
| `[place: 编号 位置 from-left]`、`[leave: 编号 to-right]` | 从画面边上走进来、走出去；写 `fade` 是淡入、淡出 |
| `[fade]`、`[fade: white 2]` | 黑场或白场转场，可以写颜色（`black`、`white`、`red`）和秒数 |
| `[shake]`、`[shake: 2]` | 画面震动 |
| `[sound: 名字]` | 放一次音效 |

两个人同台用 `left2` 和 `right3`，`left` 和 `right` 会互相挡住。

**一个文件放很多段**：把 txt 放进 `scripts/`，用 `=== chat 编号 ===`、`=== story 编号 ===`、`=== post 编号 ===` 分开。AI 给的代码框符号不用删。

规则：

- 主角（人神）不直接说话，用选项或者旁白来写。
- 选项最多 5 个，可以一层套一层。选项里的内容前面多空两格。选项里改的背景和位置，只在那个选项里有效。
- 剧情不能从选项开始，也不能停在选项上。两组选项之间至少要有一句话。
- 最多 300 句。没有配音，嘴会跟着字数动。
- 表情会一直保持到换下一个；动作只做一次。
- 名字写错了，启动器会告诉你是哪一段剧情、哪个名字。

**表情**（写后半段就行，`Loop_` 可以省略）：`Idle`、`SmallSmile`、`BigSmile`、`Smile_001`、`Smile_002`、`Laugh`、`Happy`、`Emotionless`、`CloseEye`、`Surprised`、`Confused`、`Angry_001`、`Aversion`、`Disappointing_001`、`Despair`、`Shy_Touched_001`。

**动作**：`Smile_Smiling_001`、`Laugh_BreakUp_003`、`Surprised_Dumbstruck_002`、`Shy_Flushed_Re002`、`Shy_Touched_001`、`Sad_Depressed_005`、`Sulky_Coldly_003`、`Sulky_Coldly_004`、`Upset_Re002`、`Negative_Unsatisfactory_Re007`、`Curious_Stranged_001`、`Greeting_HatTipping_001`、`Temptation_Playful_001`。

上面这些是用潘特里当模板的新角色有的。每位护卫多少有点不同，写了没有的名字，启动器会列出那位护卫有哪些。`Shy_Touched_001` 既是表情也是动作：写一次是表情，写两次就是两个都要。模板角色的笑容如果太凶，可以给新角色做自己的表情，见 `Model_Conversion_Workflow.md`。

**音乐**：`BGM_Title`、`BGM_Lobby`、`BGM_BadNews`、`BGM_Blueming`、`BGM_Dayoff`、`BGM_Dream`、`BGM_Gangsters`、`BGM_Lost`、`BGM_OfficeLady`、`BGM_PiyoPiyo`、`BGM_Tension`、`BGM_WhatThe`、`BGM_WithMe`、`BGM_WithYou`、`BGM_Character_Select_space`、`BGM_AfterFirstBatte`、`BGM_Introbuilding`、`BGM_Sunday`、`BGM_LoomingDanger`、`BGM_Imhere`、`BGM_NewBeginning`、`BGM_Volatile`、`BGM_Tropicana`、`BGM_SeasideResort`、`BGM_TheDarkKing`、`BGM_RunningOutOfTime`。

**背景**：自己的图片用横的 1024×576，放进 `assets/`（`format: 1` 为 `pictures/`）。整张图正好铺满屏幕，不用自己留边。人站在中间，重要的东西放在左右两边。游戏自带的名字以 `Dialogue_BG_` 开头，常用的有 `Dialogue_BG_ScreenShot_Lobby_Main_001`（大厅）、`Dialogue_BG_Illustration_Discover_hallway_001`（走廊）、`Dialogue_BG_Illustration_Cafe_001`（咖啡店）、`Dialogue_BG_Illustration_Park_Day_001`（公园）、`Dialogue_BG_Illustration_Gym_001`（健身房）、`Dialogue_BG_Illustration_Beach_sunset`（傍晚的海边）、`Dialogue_BG_Illustration_Downtown_Night_001`（夜晚的街）。

### 怎么一步步写一段剧情

1. **先定一件事**：这段剧情结束时，两个人的关系和开头有什么不一样？用一句话写下来。写不出来就先别动笔。
2. **接住前面的聊天**：聊天的最后一句要让人想见面，剧情从见面开始。聊天说过的事不要再说一遍。
3. **定一个地方**，再想一样东西当线索（茶杯、木刀、外套）。整段只用一到三个背景。
4. **按这个顺序写 25 到 35 句**：旁白两句交代场景，护卫出场，闲聊，一件小事打破平静，说出心里话，一个动作（旁白），最后一句有余味的话。
5. **选项放 4 到 6 组**，每组两个：一个认真，一个开玩笑。护卫的回答要不一样，但说完都能接上后面的话。
6. **最后再加表情**：情绪变了才换；动作一段只用五六次，用在吃惊、大笑、害羞这种地方。每句都有动作反而很假。
7. **用旁白写身体接触和距离**，不要让护卫自己解说。亲密的场面点到为止，用换背景或者熄灯结束。
8. **自己念一遍**：一句超过 40 个字就拆开。把名字遮住，如果换谁来说都行，就重写。

现成的例子：阿莎姬的五段剧情，在 `mods/asagi/stories/`。

## 轻语 Plus 的帖子

每条帖子是 `posts/` 里的一个 UTF-8 文本，文件名就是编号（和聊天一样，20000 到 59999）。原有的护卫也能发。

```text
by: 9001
level: 2
picture: my_photo
likes: 1200

今天的天气真好。
#散步 #好天气

@17 真是美好的一天。
  @9001 是啊。
> 下次叫上我。
  @9001 好。
```

- `by` 是发帖人，`picture` 是图片，这两行一定要写。图片可以是 `assets/` 里的（`format: 1` 为 `pictures/`），也可以是原版帖子用的。
- `level` 是好感度几级时出现；不写就马上出现。`likes` 是点赞数。
- `#` 开头的行会自动变成原版标签的蓝色。
- 评论：`@编号 内容` 是护卫说的，`> 内容` 是玩家可以发的。**顶格写开始一串新的，前面空两格就接在上一条后面。** 玩家评论后，发帖人的好感度会增加。
- 一条帖子最多 30 条评论。

写之前先看原版评论区里每个护卫怎么说话。例如妍彩英一本正经，奥丝拉爱笑，艾尔涅斯特总说怪话，贝拉三句不离祈祷，卡琳娜负责训人。

## 用 Unity 做模型和动作

要用 **Unity 2022.3**（游戏是 2022.3.62f2），平台选 Windows 64 位，渲染管线用默认的 Built-in。把做好的东西打包成 AssetBundle，放进 `bundles/`，再写清楚它代替游戏里的哪一个：

```json
"bundles": { "my.bundle": {
  "Prefabs_Weapon_MaceAndShield_ForBella": "MyHammer",
  "Bella_N01_Battle_Locomotion_Idle": "MyIdle"
} }
```

左边是游戏里的名字，右边是打包时的名字，不分大小写。可以放：模型（Prefab）、网格、材质、贴图、图片、动作、声音、文本。

- 武器模型：根物体下面放一个叫 `Root` 的空物体，网格放在它里面。**刀刃必须朝 +Z，握把中心在原点**，手是沿着这个方向握的。朝 +Y 的模型拿在手里会横过来 90 度。导入 fbx 时要连同根物体自带的旋转一起算。`live.sh hold` 能量出来。
- 动作：骨骼路径要和原来的角色一样，例如 `Bip001/Bip001 Pelvis/Bip001 Spine/…`。
- 材质要用的着色器会一起打包。试过的是自己写的简单着色器。
- 角色的整个模型带有游戏自己的脚本，不能这样代替。新角色请用下面的办法。

### 新角色的技能和职业

```json
"skills": [ {
  "id": 990001, "key": "MySlash", "like": "OnlyOneStrike", "name": "我的斩击",
  "damage": [0.6, 1.14], "text": "对敌人造成近战攻击力 {}% 的伤害。",
  "set": { "SkillAnimeFileName": "ArmingSwordAttack" },
  "level": { "SkillNeeds": { "SP": 30 }, "DistancePer10": 15, "SkillCoolDownRound": 0 }
} ],
"classes": [
  { "id": 241, "like": 20, "name": "一转", "skills": [10009, 990001] },
  { "id": 242, "like": 21, "name": "二转", "skills": [10050] },
  { "id": 243, "like": 24, "name": "三转", "skills": [11270] }
]
```

- `key` 是技能的英文代号，效果数据用它来指技能；`like` 是模板技能的代号。
- `damage` 是最低级和最高级的倍率，中间自动算好；说明文字里的 `{}` 会换成每一级的百分比。
- `set` 改技能本身（`SkillList` 表），`level` 改每一级（`SkillLevel` 表，所有等级一样）。附带的效果写在 `level` 的 `skillAssignedBuffs`，不写等级就跟着技能等级走。模板本来没有效果时加不上，要换一个有效果的模板。
- **伤害种类跟模板走**，说明文字不影响。要改成斩击：`set` 里写 `"SkillElementPropertys": { "Type": 7, "IconFileName": "UI_StatIcon_HackType" }`，`level` 里写 `"SkillDamages": { "propertyType": [7], "physicalPropertyType": [1], "elementalPropertyType": [0], "propertyIconFileName": ["UI_StatIcon_HackType"] }`。
- 照着原版效果改时，它的触发条件也会带过来。例如“命中回复行动力”的模板 556 带着一个条件，一回合只给一次；不要的话把 `BuffEffectTriggerApplyConditionType` 写成 0。
- `SkillAnimeFileName` 决定用第几号招式：`ArmingSwordAttack` 0、`SensoryConcentration` 1、`OutlawsTaunt` 3、`OnlyOneStrike` 5、`CursedTreeDomain` 6、`StartingLariat` 7、`ClimacticNeckSlash` 8、`StormBarrage` 11。
- 职业的数量要和模板角色一样，写了 `classes` 就不再有模板的技能。第一个职业要包含 10009（待命）。
- 职业可以加 `set`，内容是 `HeroClass` 表的列，例如用 `heroClassRatingStatIncrements` 写升级时加的属性。

### 新角色的语音和技能图标

技能写 `"icon": "my_slash"`，就用 `assets/my_slash.png` 当图标（`format: 1` 为 `pictures/`）。原版技能图标是 128×128 透明底，只用白、中灰、深灰三种颜色的平面图形，没有背景。

语音是 WAV 文件，放在 `heroes/<编号>/` 里，可以再分文件夹。写在角色里：

```json
"voices": { "battleStart": ["hello_1", "hello_2"], "hit": ["ouch"], "lobbyNeglect": [] },
"sounds": { "98.Voice1": ["goodbye"], "99.Voice1": ["we_won"] }
```

- `voices` 是场合：左边是场合，右边是文件名，写几个就随机播放其中一个；写 `[]` 就不出声，没写的场合还用模板的声音。嘴形按音量自动生成。常用的有 `battleStart` 战斗开始、`turnStart` 轮到自己、`hit` 受伤、`death` 倒下、`victory` 胜利、`battleLose` 失败、`infoRecruitment` 加入、`lobbyEnter` 进大厅、`lobbyNeglect` 大厅放置、`lobbyAssign` 设为大厅角色、`lobbyHeadTouchLevel1` 到 `5` 摸头。写错时启动器会列出全部名字。
- `sounds` 是战斗画面里出声的部件，用在所有招式上。部件的名字和模板角色有关，写错时也会列出来。
- 某一招要用不同的声音，就在那一招的 `moves` 里写 `sounds`，格式一样；什么时候出声写在 `times` 里，例如 `"01.Voice1-1": [ { "at": 0.33, "length": 0.33 } ]`。
- 日语和韩语两种语音设置都用同一套文件。

### 新角色在大厅的反应

`lobby` 决定动作（`motion`）、表情（`face`）和字幕（`text`），`voices` 决定声音，两边按好感度对应：

```json
"lobby": {
  "enter":   { "motion": "Asagi_N01_Emotion_Gesture_Greeting_HatTipping_001", "face": "Asagi_Emotion_Facial_Smile_Smiling_001" },
  "neglect": { "motion": "Asagi_N01_Emotion_Gesture_Upset_Re002", "text": "呼……" },
  "head0":   { "motion": "Asagi_N01_Emotion_Gesture_Sulky_Coldly_003", "text": "辛苦了。" },
  "head3":   { "motion": "Asagi_N01_Emotion_Gesture_Smile_Smiling_001", "text": "很棒呢！" }
},
"voices": { "lobbyHeadTouchLevel3": ["my_line"], "lobbyNeglect": ["my_yawn"] }
```

| 场合 | `lobby` 里的名字 | `voices` 里的名字 |
|---|---|---|
| 进大厅 | `enter` | `lobbyEnter` |
| 一段时间没人理 | `neglect` | `lobbyNeglect` |
| 摸头 | `head0` 到 `head5` | `lobbyHeadTouchLevel1` 到 `5` |
| 碰上半身 | `upper0` 到 `upper5` | `lobbyUpperBodyTouch1` 到 `5` |
| 碰下半身 | `lower0` 到 `lower5` | `lobbyLowerBodyTouch1` 到 `5` |

- 动作可以直接写新角色前缀的名字（如 `Asagi_N01_Emotion_Gesture_*`、`Asagi_Emotion_Facial_*`），也可以写模型文件里自定义的新动作名；`hw-mods` 会自动对上模板角色对应槽位（写模板原名或借用其他原版角色动作同样兼容）。
- **一个部位要有 `text` 才点得动。** 某一级没写 `text`，就用低一级的；从 0 级起一句都没写，这个部位就没有反应。`enter` 和 `neglect` 没写 `text` 时，字幕从 `greetings` 里取。
- 动作和表情没写的，保持模板角色的样子。写错场合或动作名时，启动器会说明是哪一个。
- 字幕要和声音一致，所以每一级只放一个声音。
- 更多服装会自动沿用，不用再写。
- 动作要和台词一起选：先看台词是什么意思，再找对应的动作。

### 新角色的半神

```json
"demigod": { "power": 990011, "stats": [24, 10, 32, 14, 11] }
```

- 写了以后，这个角色升到 EX 就能半神化，半神化以后可以代替人神当队长，也可以一个人上场。
- `power` 是半神自己的被动技能，可以是游戏里的，也可以是这个 Mod 里加的。
- `stats` 是半神化以后的五项能力：力量、智力、敏捷、体质、灵巧。**它会代替角色原来的能力**，不是加上去，所以要写得比平时高。不写就和模板角色一样。
- EX+1 到 EX+6 的效果，原版是看灵巧加了几点来判断的，半神化以后灵巧会变，判断就错了。新角色请用精神来数：升级时每次 EX+ 加 1 点精神，效果的成功率写 `max[(stat:other[spi]-0)*1000!0]`（EX+1）、`-1`（EX+2），以此类推。

### 新的神威

以某个神威为模板做一个技能，它就会自动进入「红色神话碎片」的抽取池，所有半神都能抽到，启动器里也能直接选：

```json
"skills": [ {
  "id": 990012, "key": "OtherworldAuthority", "like": "DivineAuthorityOfFlame",
  "name": "异世界的神威", "text": "最终伤害增加{5,7,9,12,15}%。", "icon": "my_authority",
  "level": { "skillAssignedBuffs": [ { "BuffEffectIndex": 9023, "BuffEffectTriggers": { "Type": 12 } } ] }
} ]
```

- 神威固定 5 个等级。原版的 10 个神威都叫 `DivineAuthorityOf…`。
- 关掉 Mod 时，用着它的半神会先换成原版的第一个神威，等级不变；重新打开就换回来。这期间玩家自己选了别的，就保留玩家选的。

### 新角色的招式

`moves` 用模板角色的一个招式做底，换动作、改时间：

```json
"moves": [ { "place": 7, "like": 0, "motion": "MyLeap", "times": {
  "hit": [ { "at": 1.257, "length": 0.3 } ],
  "FX_PC_My_Slash_001": [ 0.09, 1.23 ]
} } ]
```

- `place` 是招式的编号，`like` 是模板角色的哪一招，`motion` 是模型文件里的动作名。
- `times` 按零件的名字写什么时候出现（秒）：`at` 开始，`length` 多长，`from` 从零件的第几秒播起，`speed` 速度。只写一个数字就是开始时间。没写到的零件不出现。常用的模板节点支持语义简写：`hit`（对应 `Action_Hit_Notify_*` 命中伤害节点）、`camera`（对应 `Action_ChangeCamera_*` 切镜头节点）、`camera_reset`（对应 `Action_ChangeMainCamera` 恢复主镜头），无需再写带模板名或官方错拼的长名字。
- `teleport` 是角色移动到目标旁边的时间：`{ "at": 0.4, "length": 0.1 }`。只用于会移动的技能（`IsMovingSkill`），不写就在招式结束后才移动。
- `near` 让角色只在演出时到目标面前，站位不变，不管目标离多远：`{ "at": 0.16, "until": 1.76, "distance": 1.9 }`。`at` 过去，`until` 回来，`distance` 是离目标几米。特效、分身和镜头都跟着。远距离技能和支援攻击用它，不要再写 `teleport`。
- `hits` 是伤害之前的每一刀什么时候打中：`[ 0.47, 0.9 ]`。目标每次都会有受击动作，不算伤害。最后一刀由带伤害的零件负责，不用写进来。
- `hit_effect` 是 `hits` 每次命中时在敌人身上放的特效，写模型文件里预制体的名字。不写就用模板招式的。也可以写一串名字：每一击按顺序换下一个，用完从头再来，连击看起来就不会每刀一样。
- 造成伤害时的特效写在角色上，和 `moves` 并列：`"damage_effect": "MyHit", "critical_effect": "MyCritical"`。敌人真正掉血的那一刻才放，暴击时放后一个；被闪避时不放，流血之类的持续伤害也不放。只写前一个，暴击也用它。
- `runner` 用在支援友军的招式上：`{ "prefab": "MyRunner", "at": 0.5 }`。角色站在原地不动，到 `at` 秒时，友军刚打中几个敌人，就从她身上朝每个敌人各放出一个，不管多远。镜头先只拍她，分身冲出去后移到离她最近的那个敌人和他 4 米内的其他人，不会为了装下全场而拉远。这时支援只伤害被友军打中的敌人，一个不漏，别人也不会受伤；技能自己的范围要写得够大。预制体里要有 `Way/Runner/Body/Upright` 这几层，`Runner` 沿 z 从 0 走到 1，`version.dll` 会把这段路拉到敌人的距离。做法见 `Resources/mod-conversion/uni/Assets/Editor/Show.cs` 的 `Support`。
- 会瞬移的招式，要在它的技能里写 `"set": { "IsUseSkillCutSceneBG": false }`。这一项打开时，游戏出招期间会把地图换成一小块舞台，招式结束再换回来；人已经到了别处，周围的景色就会突然变样。
- 带 `camera` 的招式反过来，要写 `true`。这一项同时管三件事：换小舞台、隐藏血条和回合栏、右上角出现“跳过”。镜头切回俯视时地图会一起还原，所以不会看到景色变样。
- 新招式做完，手动和自动战斗都要各打一场。自动战斗时游戏会先替每个技能算一遍效果，技能表里照抄来的某一项不合适，战斗就会停住不动。
- `effects` 是跟着角色出现的东西，例如分身、刀光：`[ { "prefab": "MyShow", "at": 0, "length": 3 } ]`。`prefab` 是模型文件里预制体的名字，里面的动画会自己播放。
- `camera` 是模型文件里给镜头用的动作名，只有本来就带镜头的招式（例如终结技）能用。镜头贴得很近也不会切掉头发或手。
- 编号 `63` 是入场：进入战斗时自动播放一次，演完战斗才开始（最多等 30 秒）。开场台词写在这一招的 `sounds` 里，战斗开始时不会再说一遍。原有角色没有这么多招式，不受影响。
  黑幕一拉开就是入场的画面，看不到角色先站着。编号 63 的 `03.Motion01` 到 `06` 可以各放一个音效，写在 `sounds` 里。

### 新角色的更多服装

写在 `costumes` 里，`like` 填这名角色初始服装的编号：

```json
"costumes": [ {
  "id": 60101, "like": 60100, "name": "长裙", "model": "dress.bundle",
  "cloth": [ { "like": "Magica Cloth_Cloak", "bones": ["Skirt_L_01", "Skirt_R_01"], "joined": false } ]
} ]
```

- `model` 是这件服装的模型文件，做法和下面“新角色的模型”一样，只放网格、材质和骨骼，不放动作。文件里没有的部分（例如 `Hair`、`Face`）沿用初始服装的。动作、声音、技能全部共用。
- 网格的材质必须在文件里。
- 骨骼可以比模板角色多，例如裙摆和飘带：把它们挂在已有的骨骼下面就行，名字不能重复。
- `cloth` 让骨骼摆动。`like` 是模板角色预制体里一个布料部件的名字，新的会照它的软硬和碰撞来动；`bones` 是每一条的第一根骨骼，它自己不动，下面的会动。`joined` 表示相邻的几条连成一片。不写 `cloth`，多出来的骨骼就跟着身体走。
- 布料会穿进身体时，在 `cloth` 的那一项里再加下面几样，都可以不写：

```json
"radius": 0.13, "widens": true,
"around": [ { "bone": "Bip001 L Thigh", "at": [-0.2, 0, 0], "radius": 0.09, "length": 0.5, "along": "x" } ],
"wall": { "distance": 0.17, "bone": "Bip001 Pelvis", "at": [0.6, 0, 0] }
```

  - `radius` 是布料离身体至少多远（米）。`widens` 表示从上到下逐渐变大，最上面是 0。
  - `around` 是布料要避开的身体部位，每个是骨骼上的一根圆柱。不写就用模板角色的，它只适合模板角色自己的衣服。
  - 背后的披风被手臂穿过时，手臂的圆柱要往手臂**前方**加厚（现在用的是中心前移 0.1 米、半径 0.14 米）。只包住手臂的细圆柱没有用：薄布可以停在手臂前面，也不算碰到。
  - `wall` 是挡板：布料最多能从原来的位置往身体里靠多少米（最末端的数，越往上越小）。动作很快时圆柱挡不住，挡板挡得住。“外面”的方向从 `bone` 上的一个点往外算，这个点要在布料的下方或身后，例如两脚之间。
  - 有 `wall` 的布，招式里的冲刺和瞬移最多按每秒 2.5 米算。不然裙子会被全速甩开，落地时整片翻起来。这是自动的，不用写。
  - 照原版的做法：210 个原版角色里有 91 条裙子，66 条用了挡板，距离大多是 0；三条以上的布大多用 `joined` 连成一片。挡板只适合挂在躯干上的布，挂在手和头上的不要写。
- 图片放 `costumes/<编号>/`，使用 `face.png`、`party.png`、`full.png`（不写模板角色名；`format: 1` 仍兼容模板角色服装名）。
- 招式里的分身（`effects` 的预制体里，和角色用同一套网格的模型）会自动穿上当前服装。分身要是完整的角色预制体，各部分的名字不能改。分身的动作是事先算好的，多出来的裙摆和飘带跟着身体走，不会自己摆动。
  `runner` 冲出去的分身也会换装。

### 新角色的模型

在新角色里写 `"model": "my.bundle"`，文件放在 `bundles/`。文件里最多一个角色预制体，加上 `effects` 用到的预制体和任意多个动作：

- **网格**：带骨骼的网格要和模板角色的部分同名（例如 `Body`、`Hair`、`Face`），骨骼也用模板角色的名字。骨骼的位置可以不同，会按文件里的来。模板角色没有的骨骼会加进去。
- **材质**：网格带材质时，材质、贴图和着色器都用文件里的；一个网格可以分成几块，每块一个材质。不带材质就用模板角色的。实心的材质把绘制顺序（Render Queue）设成 2000：大厅会把没有深度的东西当成背景弄模糊。
- **动作**：用新角色前缀命名即可自动代替模板角色的对应动作（例如 `Asagi_N01_Battle_Locomotion_Idle` 自动匹配模板的 `Pantheri_N01_Battle_Locomotion_Idle`，表情动作 `Asagi_Emotion_Facial_*` 同理；旧版直接写模板原名仍兼容）。没有写事件的动作会沿用原来的脚步声等，时间按长度换算。
- 贴着旧网格的布料模拟会关掉，骨骼上的保留。

打包用的脚本，放在 Unity 项目的 `Assets/Editor` 里，从菜单 `Mod/打包` 运行，结果在项目的 `out` 文件夹：

```csharp
using UnityEditor;

public static class MakeMod
{
    [MenuItem("Mod/打包")]
    static void Make()
    {
        System.IO.Directory.CreateDirectory("out");
        var bundle = new AssetBundleBuild
        {
            assetBundleName = "my.bundle",
            assetNames = new[] { "Assets/MyHammer.prefab", "Assets/MyIdle.anim" },
            addressableNames = new[] { "MyHammer", "MyIdle" },
        };
        BuildPipeline.BuildAssetBundles("out", new[] { bundle },
            BuildAssetBundleOptions.ChunkBasedCompression, BuildTarget.StandaloneWindows64);
    }
}
```

## 修改数据

```json
"tables": { "Hero": {
  "change": [ { "where": { "HeroID": 17 }, "set": { "Move": 90 } } ],
  "add": [ { "like": { "HeroID": 17 }, "set": { "HeroID": 9002 } } ]
} }
```

服务器不知道 `tables` 里的改动，所以费用、奖励、材料这类由服务器计算的内容改了只有显示会变。

## 规则

- 顺序：排在后面的 Mod 优先。重复时用后面的，启动器会写出和谁重复。
- 写错的 Mod 会自动停用并说明原因，其他 Mod 照常使用。
- 关掉或删除 Mod 时，存档里属于它的角色、服装、武器、道具和邮件会收起来；再打开就原样回来，包括等级和好感度。
- 第一次打开、改了 Mod、换了启动器的 Mod 功能或游戏更新后，启动器会重做 Mod 文件；窗口先出现，做完才能开始游戏。没变的图片和服装沿用上次的。平时打开不用重做。
- 游戏更新后会自动重做 Mod 文件。如果游戏的数据格式变了，相关的 Mod 会停用并提示。
- 游戏运行时不能开关 Mod。
