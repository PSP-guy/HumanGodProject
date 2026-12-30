//! The maps of the live events that have stages but no map in the game.
//!
//! The map of another event has the same number of stories and stages. It is still in the game and is not needed, as
//! only one past event runs at a time. All its numbers are changed to those of the event that runs, and it is entered
//! under this event. If the map is not exactly the expected one, nothing is changed.

use std::ffi::c_void;

use crate::crash_guard::{guarded, Fuse};
use crate::il2cpp::{Il2CppApi, Il2CppMethodInfo};
use crate::logger;

use super::event_dates;

static FUSE: Fuse = Fuse::new("borrowed_map");

struct Borrowed {
    event: i32,
    /// The event whose map is used, and how many of its pages.
    from: i32,
    pages: i32,
    /// First stage there, first stage here and how many follow each other.
    stages: &'static [(i32, i32, i32)],
    /// Rows of `DialogueEvent`: there and here.
    stories: &'static [(i32, i32)],
}

const MAPS: [Borrowed; 3] = [
    Borrowed {
        event: 10,
        from: 21,
        pages: 2,
        stages: &[(1, 1, 10), (21, 11, 10)],
        stories: &[(10030, 10002), (10031, 10003)],
    },
    Borrowed { event: 11, from: 19, pages: 1, stages: &[(1, 1, 3)], stories: &[(10028, 10021)] },
    Borrowed { event: 14, from: 19, pages: 1, stages: &[(1, 1, 3)], stories: &[(10028, 10023)] },
];
/// A point has its number in what it opens and in the condition to be shown.
const PLACES: usize = 2;
/// Where a boxed value starts.
const BOXED: usize = 0x10;
/// Far more than any list of a map has.
const MAX_LIST: i32 = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Number {
    Stage(i32, i32),
    Story(i32),
}

impl Borrowed {
    fn new_number(&self, old: Number) -> Option<Number> {
        match old {
            Number::Stage(event, stage) if event == self.from => {
                let is_in = |first: i32, count: i32| (first..first + count).contains(&stage);
                let (old, new, _) = self.stages.iter().find(|(first, _, count)| is_in(*first, *count))?;
                Some(Number::Stage(self.event, stage - old + new))
            }
            Number::Stage(..) => None,
            Number::Story(id) => self.stories.iter().find(|(old, _)| *old == id).map(|(_, new)| Number::Story(*new)),
        }
    }

    /// The new numbers, if the map has each expected number in both places and no other.
    fn new_numbers(&self, old: &[Number]) -> Option<Vec<Number>> {
        let new: Vec<_> = old.iter().map(|n| self.new_number(*n)).collect::<Option<_>>()?;
        let points = self.stages.iter().map(|(.., count)| *count as usize).sum::<usize>() + self.stories.len();
        let is_complete = new.iter().all(|n| new.iter().filter(|other| *other == n).count() == PLACES);
        (is_complete && new.len() == points * PLACES).then_some(new)
    }
}

/// Reads the objects of the game by the names of their fields.
struct Reader<'a>(&'a Il2CppApi);

impl Reader<'_> {
    unsafe fn place(&self, object: *mut c_void, name: &str) -> Option<*mut c_void> {
        Some(object.byte_add(self.0.find_field_offset(*object.cast(), name)?))
    }

    unsafe fn field(&self, object: *mut c_void, name: &str) -> Option<*mut c_void> {
        let value = self.place(object, name)?.cast::<*mut c_void>().read();
        (!value.is_null()).then_some(value)
    }

    unsafe fn count(&self, list: *mut c_void) -> Option<i32> {
        let count = self.0.invoke(list, "get_Count", &mut [])?.byte_add(BOXED).cast::<i32>().read();
        (0..=MAX_LIST).contains(&count).then_some(count)
    }

    unsafe fn list(&self, object: *mut c_void, name: &str) -> Option<Vec<*mut c_void>> {
        let list = self.field(object, name)?;
        (0..self.count(list)?).map(|mut i| self.0.invoke(list, "get_Item", &mut [(&raw mut i).cast()])).collect()
    }

    /// The places of the numbers in one part of a point.
    unsafe fn numbers(&self, part: *mut c_void, found: &mut Vec<(*mut i32, Number)>) -> Option<()> {
        let names = match self.0.class_name(part)?.as_str() {
            "StoryLinePointLiveStageEventData" => ["_liveEventID", "_liveEventStageEventID"],
            "VisibleConditionLiveStageEvent" => ["LiveEventID", "StageEventID"],
            "StoryLinePointDialogueEventData" => ["_dialogueID", ""],
            "VisibleConditionDialogueEvent" => ["DialogueEventID", ""],
            "StoryLineVisiblePolicy" => {
                for condition in self.list(self.field(part, "_compositeCondition")?, "_listCondition")? {
                    self.numbers(condition, found)?;
                }
                return Some(());
            }
            _ => return Some(()),
        };
        let first = self.place(part, names[0])?.cast::<i32>();
        let number = if names[1].is_empty() {
            Number::Story(first.read())
        } else {
            let second = self.place(part, names[1])?.cast::<i32>();
            if second != first.add(1) {
                return None;
            }
            Number::Stage(first.read(), second.read())
        };
        found.push((first, number));
        Some(())
    }

    unsafe fn map_numbers(&self, pages: &[*mut c_void]) -> Option<Vec<(*mut i32, Number)>> {
        let mut found = Vec::new();
        for page in pages {
            for item in self.list(*page, "ListStoryLinePageItemData")? {
                for point in self.list(self.field(item, "StoryLineSO")?, "_listStoryLinePoints")? {
                    for part in self.list(point, "_listMetaData")? {
                        self.numbers(part, &mut found)?;
                    }
                }
            }
        }
        Some(found)
    }

    unsafe fn has(&self, dictionary: *mut c_void, mut key: i32) -> Option<bool> {
        let answer = self.0.invoke(dictionary, "ContainsKey", &mut [(&raw mut key).cast()])?;
        Some(answer.byte_add(BOXED).cast::<bool>().read())
    }

    unsafe fn method(
        &self,
        object: *mut c_void,
        name: &str,
        args: i32,
    ) -> Result<*const Il2CppMethodInfo, &'static str> {
        self.0.find_method(*object.cast(), name, args).map(|(method, _)| method).ok_or("a method is missing")
    }

    unsafe fn lend(&self, stories: *mut c_void, map: &Borrowed) -> Result<(), &'static str> {
        let maps = self.field(stories, "_dicLiveEventData").ok_or("no maps")?;
        let navigation = self.field(stories, "_storyLineNavigationMap").ok_or("no navigation")?;
        let mut from = map.from;
        if self.has(maps, from) != Some(true) {
            return Err("the other map is missing");
        }
        let wrapper = self.0.invoke(maps, "get_Item", &mut [(&raw mut from).cast()]).ok_or("the map is empty")?;
        let group = self.field(wrapper, "_baseStoryLinePageGroupSO").ok_or("the map is empty")?;
        let pages = self.list(group, "ListStoryLinePageSO").ok_or("no pages")?;
        let used = pages.get(..map.pages as usize).ok_or("too few pages")?;
        let found = self.map_numbers(used).ok_or("the map has another form")?;
        let old: Vec<_> = found.iter().map(|(_, number)| *number).collect();
        let new = map.new_numbers(&old).ok_or("the map has other stages")?;

        let list = self.field(group, "ListStoryLinePageSO").ok_or("no pages")?;
        let remove = self.method(list, "RemoveAt", 1)?;
        let set_key = self.method(wrapper, "set_Key", 1)?;
        let add_points = self.method(navigation, "BuildMapByStoryLinePageGroupSOWrapper", 1)?;
        let enter = self.method(maps, "set_Item", 2)?;

        // Everything is known now, and from here on the map belongs to the event.
        for mut last in (map.pages..pages.len() as i32).rev() {
            if !self.0.call(remove, list, &mut [(&raw mut last).cast()]) {
                return Err("cannot remove a page");
            }
        }
        for ((place, _), number) in found.iter().zip(new) {
            match number {
                Number::Stage(event, stage) => place.cast::<[i32; 2]>().write([event, stage]),
                Number::Story(id) => place.write(id),
            }
        }
        let mut event = map.event;
        let key = (&raw mut event).cast();
        let is_entered = self.0.call(set_key, wrapper, &mut [key])
            && self.0.call(add_points, navigation, &mut [wrapper])
            && self.0.call(enter, maps, &mut [key, wrapper]);
        is_entered.then_some(()).ok_or("cannot enter the map")
    }
}

/// Makes the map of the chosen event if it needs one and has none yet. `stories` is the `StoryLineDataManager`.
pub unsafe fn prepare(api: &Il2CppApi, stories: *mut c_void, event: i32) {
    if event_dates::without_page() == Some(event) {
        guarded(&FUSE, (), || make(api, stories, event));
    }
}

unsafe fn make(api: &Il2CppApi, stories: *mut c_void, event: i32) {
    let Some(map) = MAPS.iter().find(|map| map.event == event) else { return };
    let reader = Reader(api);
    let Some(maps) = reader.field(stories, "_dicLiveEventData") else { return };
    if reader.has(maps, event) != Some(false) {
        return;
    }
    let result = match reader.lend(stories, map) {
        Ok(()) => format!("OK: event {event} uses the map of event {}", map.from),
        Err(reason) => format!("skip, event {event} stays without a map: {reason}"),
    };
    logger::log_line("borrowed_map", &result);
}

#[cfg(test)]
mod tests {
    use super::{Borrowed, Number, MAPS, PLACES};

    fn original(map: &Borrowed) -> Vec<Number> {
        let stages = map.stages.iter().flat_map(|(first, _, count)| *first..first + count);
        let points = stages.map(|s| Number::Stage(map.from, s)).chain(map.stories.iter().map(|s| Number::Story(s.0)));
        points.flat_map(|n| [n; PLACES]).collect()
    }

    #[test]
    fn a_borrowed_map_gets_the_stages_of_the_event() {
        for map in &MAPS {
            let new = map.new_numbers(&original(map)).unwrap();
            let count = map.stages.iter().map(|s| s.2).sum::<i32>();
            for stage in 1..=count {
                assert_eq!(new.iter().filter(|n| **n == Number::Stage(map.event, stage)).count(), PLACES);
            }
        }
        assert_eq!(MAPS[0].new_number(Number::Stage(21, 30)), Some(Number::Stage(10, 20)));
    }

    #[test]
    fn another_map_is_refused() {
        let map = &MAPS[1];
        let mut numbers = original(map);
        numbers.pop();
        assert_eq!(map.new_numbers(&numbers), None);
        numbers.push(Number::Story(1));
        assert_eq!(map.new_numbers(&numbers), None);
        assert_eq!(map.new_number(Number::Stage(19, 4)), None);
        assert_eq!(map.new_number(Number::Stage(18, 1)), None);
        assert_eq!(map.new_numbers(&[]), None);
    }
}
