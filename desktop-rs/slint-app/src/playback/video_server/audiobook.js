"use strict";

const byId = id => document.getElementById(id);
const book = JSON.parse(byId("book").textContent);
const words = book.words;
const chapters = book.chapters;
const audio = document.querySelector("audio");
const slider = byId("position");
const speed = byId("speed");
const storageKey = "clarp-audiobook:" + book.artifactId;
let selected = -1;
let source = "";
let pending = null;
let wantsPlayback = false;
let playRequest = 0;
let lastSavedAt = 0;
let lastSaved = "";
// Opening the book is not listening to it: only the user moves their place.
let touched = false;

function send(event) {
    window.ipc?.postMessage(JSON.stringify(event));
}

// The words come from the app, in its language; {0} is the first value.
function fill(text, values) {
    return text.replace(/\{(\d)\}/g, (_, at) => String(values[at]));
}

function clock(seconds) {
    const whole = Math.max(0, Math.floor(seconds));
    const hours = Math.floor(whole / 3600);
    const minutes = Math.floor(whole / 60) % 60;
    const pad = part => String(part).padStart(2, "0");
    return (hours > 0 ? hours + ":" + pad(minutes) : minutes) + ":" + pad(whole % 60);
}

function select(index) {
    if (index === selected) return;
    if (selected >= 0) buttons[selected].removeAttribute("aria-current");
    selected = index;
    buttons[index].setAttribute("aria-current", "true");
    byId("current").textContent = fill(words.current, [index + 1, chapters.length, chapters[index].title]);
    byId("prev").disabled = index === 0;
    byId("next").disabled = index === chapters.length - 1;
}

function updateTransport() {
    const position = pending ?? audio.currentTime;
    const duration = audio.duration;
    slider.disabled = pending !== null || !Number.isFinite(duration) || duration <= 0;
    slider.max = slider.disabled ? "1" : String(duration);
    slider.value = slider.disabled ? "0" : String(position);
    byId("time").textContent = clock(position) + (slider.disabled ? "" : " / " + clock(duration));
    byId("play").textContent = wantsPlayback ? words.pause : words.play;
}

function save(force = false) {
    if (!touched || selected < 0 || byId("error").hidden === false) return;
    const now = Date.now();
    if (!force && (pending !== null || now - lastSavedAt < 2000)) return;
    const state = {chapterIndex: selected, position: pending ?? audio.currentTime};
    const finished = audio.ended && selected === chapters.length - 1;
    const json = JSON.stringify([state, finished, wantsPlayback]);
    if (json === lastSaved) return;
    lastSaved = json;
    lastSavedAt = now;
    keep(finished ? {chapterIndex: 0, position: chapters[0].start} : state);
    const duration = pending === null && Number.isFinite(audio.duration) ? audio.duration : null;
    send({heard: {...state, duration, finished, settled: force, playing: wantsPlayback, rate: audio.playbackRate}});
}

function keep(state) {
    try { localStorage.setItem(storageKey, JSON.stringify(state)); } catch {}
}

// The user went on from here on another device. A page that plays keeps its own place.
window.follow = state => {
    if (wantsPlayback || !audio.paused || !chapters[state.chapterIndex]) return;
    touched = false;
    keep(state);
    openChapter(state.chapterIndex, state.position, false);
};

function seek(position) {
    const duration = audio.duration;
    audio.currentTime = Math.max(0, Number.isFinite(duration) ? Math.min(duration, position) : position);
}

function play() {
    wantsPlayback = true;
    touched = true;
    const request = ++playRequest;
    // Calling play even if metadata is pending keeps the user gesture on the new source.
    audio.play().catch(() => {
        if (request === playRequest && audio.paused && !audio.error) wantsPlayback = false;
        updateTransport();
    });
    updateTransport();
}

function openChapter(index, position = chapters[index].start, remember = true) {
    const chapter = chapters[index];
    const shouldPlay = wantsPlayback;
    select(index);
    byId("error").hidden = true;
    if (source !== chapter.path) {
        source = chapter.path;
        pending = position;
        audio.src = source;
        audio.playbackRate = Number(speed.value);
        if (shouldPlay) play();
    } else if (audio.readyState >= 1) {
        seek(position);
        if (shouldPlay && audio.paused) play();
    } else {
        pending = position;
    }
    updateTransport();
    if (remember) {
        touched = true;
        save(true);
    }
}

function changeChapter(offset) {
    const next = selected + offset;
    if (next >= 0 && next < chapters.length) openChapter(next);
}

function seekBy(seconds) {
    if (pending !== null) return;
    touched = true;
    seek(audio.currentTime + seconds);
}

function selectTimestamp() {
    // Timestamp chapters share a file. Restrict this search to the contiguous
    // run so a reused main file on the far side of a separate track stays in order.
    let first = selected;
    while (first > 0 && chapters[first - 1].path === source) first--;
    let current = chapters[selected].start <= audio.currentTime ? selected : first;
    for (let index = first; index < chapters.length && chapters[index].path === source; index++) {
        if (chapters[index].start <= audio.currentTime && chapters[index].start > chapters[current].start) {
            current = index;
        }
    }
    select(current);
}

const buttons = chapters.map((chapter, index) => {
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    for (const [className, text] of [
        ["number", String(index + 1)],
        ["title", chapter.title],
        ["duration", chapter.duration === null ? "" : clock(chapter.duration)],
    ]) {
        const label = document.createElement("span");
        label.className = className;
        label.textContent = text;
        button.append(label);
    }
    button.addEventListener("click", () => openChapter(index));
    item.append(button);
    byId("chapters").append(item);
    return button;
});

document.documentElement.lang = words.language;
document.title = book.title;
byId("prev").textContent = words.previous;
byId("next").textContent = words.next;
byId("back").textContent = words.back;
byId("forward").textContent = words.forward;
byId("speed-label").textContent = words.speed;
byId("chapters-heading").textContent = words.chapters;
byId("position").setAttribute("aria-label", words.position);
byId("transport").setAttribute("aria-label", words.controls);
byId("back").setAttribute("aria-label", words.backLabel);
byId("forward").setAttribute("aria-label", words.forwardLabel);
byId("error").textContent = book.error;
byId("title").textContent = book.title;
byId("author").textContent = book.author;
byId("author").hidden = !book.author;
if (book.poster) {
    const cover = byId("cover");
    cover.addEventListener("error", () => { cover.hidden = true; });
    cover.src = book.poster;
    cover.hidden = false;
}

byId("prev").addEventListener("click", () => changeChapter(-1));
byId("next").addEventListener("click", () => changeChapter(1));
byId("back").addEventListener("click", () => seekBy(-15));
byId("forward").addEventListener("click", () => seekBy(15));
byId("play").addEventListener("click", () => {
    if (wantsPlayback) {
        wantsPlayback = false;
        audio.pause();
        save(true);
        updateTransport();
    } else {
        if (audio.ended) seek(chapters[selected].start);
        play();
    }
});
slider.addEventListener("input", () => {
    touched = true;
    seek(Number(slider.value));
});
speed.addEventListener("change", () => { audio.playbackRate = Number(speed.value); });
audio.addEventListener("loadedmetadata", () => {
    const position = pending;
    pending = null;
    if (position !== null) seek(position);
    updateTransport();
});
audio.addEventListener("timeupdate", () => {
    if (pending !== null || audio.seeking || audio.ended) return;
    selectTimestamp();
    const current = chapters[selected];
    const next = chapters[selected + 1];
    const end = current.end ?? (current.duration === null ? null : current.start + current.duration);
    if (wantsPlayback && next && next.path !== source && end !== null && audio.currentTime >= end) {
        changeChapter(1);
    }
    updateTransport();
    save();
});
audio.addEventListener("seeked", () => {
    if (pending !== null) return;
    selectTimestamp();
    updateTransport();
    save(true);
});
audio.addEventListener("ended", () => {
    if (selected + 1 < chapters.length) {
        wantsPlayback = true;
        changeChapter(1);
    } else {
        wantsPlayback = false;
        updateTransport();
        save(true);
    }
});
audio.addEventListener("playing", () => {
    send("playing");
    if (pending === null) save(true);
});
audio.addEventListener("pause", () => save(true));
audio.addEventListener("error", () => {
    wantsPlayback = false;
    byId("error").hidden = false;
    updateTransport();
});
window.addEventListener("pagehide", () => save(true));
document.addEventListener("keydown", event => {
    if (event.key === "Escape") {
        send("escape");
        event.preventDefault();
    }
});

let resume = book.resume;
try { resume = JSON.parse(localStorage.getItem(storageKey)) ?? resume; } catch {}
if (resume && Number.isInteger(resume.chapterIndex) && chapters[resume.chapterIndex]
    && Number.isFinite(resume.position) && resume.position >= 0) {
    openChapter(resume.chapterIndex, resume.position, false);
} else {
    openChapter(0, chapters[0].start, false);
}
