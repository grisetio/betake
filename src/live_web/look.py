from __future__ import annotations

import asyncio
import dataclasses
import functools

from .driver import DriverBox, SemanticDriver
from .look_image import ImageRef, LookImage, scale_view
from .observation import (
    DescribedElement,
    ElementDescriptor,
    ObservationEngine,
    ObservationEngineError,
    is_interactive_role,
)
from .registry import LOOK_MAX_EDGE, LOOK_MAX_ZOOM, LOOK_ZOOM_EDGE

VISUAL_REF_ROLE = "clickable"


async def look_at(
    driver: SemanticDriver,
    observations: ObservationEngine,
    workspace_id: str,
    tab_id: str,
    *,
    target: object | None = None,
    target_ref: str | None = None,
) -> LookImage:
    try:
        survey = await observations.survey(workspace_id, tab_id, target=target)
    except ObservationEngineError:
        survey = None
    elements = (
        ()
        if survey is None
        else tuple(
            element
            for element in survey.elements
            if element.target is not None
            and is_interactive_role(element.descriptor.role)
        )
    )
    view = await driver.capture_view(
        tab_id, target=target, marks=[element.target for element in elements]
    )
    visible = [
        element
        for element, box in zip(elements, view.marks, strict=True)
        if box is not None
    ]
    clickables = [
        DescribedElement(
            ElementDescriptor(VISUAL_REF_ROLE, clickable.name, None, False),
            clickable.target,
            reportable=False,
        )
        for clickable in view.clickables
    ]
    refs: tuple[str | None, ...] = ()
    if survey is not None and (visible or clickables):
        attached = [*visible, *clickables]
        active = observations.active_refs(workspace_id, tab_id)
        active_refs = list(active)
        matches = await driver.same_elements(
            tab_id,
            [active[ref] for ref in active_refs],
            [element.target for element in attached],
        )
        refs = observations.attach(
            workspace_id,
            tab_id,
            survey.token,
            attached,
            {
                index: active_refs[match]
                for index, match in enumerate(matches)
                if match is not None
            },
            supersede=target is None,
        )
    by_target = {
        id(element.target): ref for element, ref in zip(visible, refs, strict=False)
    }
    labels = [by_target.get(id(element.target)) for element in elements]
    clickable_labels = list(refs[len(visible) :]) or [None] * len(clickables)
    listed = dataclasses.replace(
        view,
        marks=(*view.marks, *(clickable.box for clickable in view.clickables)),
        clickables=(),
    )
    all_labels = [*labels, *clickable_labels]
    image = await asyncio.to_thread(
        functools.partial(
            scale_view,
            max_edge=LOOK_MAX_EDGE,
            max_zoom=1.0 if target is None else LOOK_MAX_ZOOM,
            zoom_edge=LOOK_ZOOM_EDGE,
        ),
        listed,
    )
    descriptors = [
        *(element.descriptor for element in elements),
        *(element.descriptor for element in clickables),
    ]
    requested = (
        None
        if target is None or target_ref is None
        else observations.descriptor_of(workspace_id, tab_id, target_ref)
    )
    itself = (
        ()
        if requested is None or target_ref is None
        else (
            ImageRef(
                target_ref,
                requested.role,
                requested.name,
                DriverBox(0, 0, image.width, image.height),
            ),
        )
    )
    return dataclasses.replace(
        image,
        refs=(
            *itself,
            *(
                ImageRef(label, descriptor.role, descriptor.name, box)
                for label, descriptor, box in zip(
                    all_labels, descriptors, image.boxes, strict=True
                )
                if label is not None and box is not None and label != target_ref
            ),
        ),
    )
