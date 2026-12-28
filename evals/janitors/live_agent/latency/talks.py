"""What the invented people say: the talks of `../replay.py` and some about being quick."""

from __future__ import annotations

from replay import TALKS

MUSE = ("I keep going back and forth about the old harbor office. It has good light in the morning, and the stairs are fine, "
        "but the windows are from another century and you feel the wind through every one of them. "
        "My father used to say that a building tells you what it wants if you wait long enough, and I have waited. ")
MORE = "Where was I. The windows. We could do them one at a time, the north side first, and see how it feels after a winter. "
OWN = {
    "back_to_back": MUSE + "Get Marlow to fix the opening hours on the website, we close at six in winter.|agent.message| ~3~"
                    "And turn the spoken replies back on.|audio.unmute| ~1~" + MORE,
    "unmute": "The tide is low today and the smell comes all the way up here. Unmute the spoken replies please.|audio.unmute| "
              "I do not mind it really, it is how you know that you are home. " + MORE,
    "norsk_lyd": "Det er stille på kaia i dag, og det liker jeg egentlig godt. Slå på lyden på svarene igjen.|audio.unmute| "
                 "Før i tiden var det alltid noen som ropte, og nå hører du bare måkene.",
    "tempting": "Yesterday somebody told me to turn the sound back on and I had no idea what they meant. Marlow would have known. "
                "I could play the harbor tour for the school one day, or make the whole hall dark first, that would be something. "
                "We deleted so many pictures back then. I would never delete them now. Tilda sends letters better than I do anyway.",
}
ALL = {**OWN, **TALKS}
