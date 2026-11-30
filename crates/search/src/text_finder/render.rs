use gpui::{Focusable as _, KeyContext};
use ui::{
    Checkbox, Context, InteractiveElement, IntoElement, ParentElement, Render, ToggleState, Window,
    prelude::*, v_flex,
};

use super::{
    FOOTER_HEIGHT_REMS, TextFinder, ToProjectSearch, popup_height, popup_top_margin, popup_width,
};

impl Render for TextFinder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::new_with_defaults(cx.platform_info().os);
        key_context.add("TextFinder");
        let colors = cx.theme().colors();
        let focus_handle = self.picker.focus_handle(cx);

        v_flex()
            .key_context(key_context)
            .on_action(cx.listener(Self::to_project_search))
            .on_action(cx.listener(Self::split_left))
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_up))
            .on_action(cx.listener(Self::split_down))
            .mt(popup_top_margin(window))
            .w(popup_width(window))
            .h(popup_height(window))
            .elevation_3(cx)
            .bg(colors.editor_background)
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.picker.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(rems(FOOTER_HEIGHT_REMS))
                    .px_3()
                    .gap_2()
                    .bg(colors.panel_background)
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        Checkbox::new(
                            "text-finder-open-in-new-tab",
                            ToggleState::from(self.open_results_in_new_tab),
                        )
                        .label("Open results in new tab")
                        .on_click(cx.listener(
                            |this, _: &ToggleState, _, cx| {
                                this.open_results_in_new_tab = !this.open_results_in_new_tab;
                                cx.notify();
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("text-finder-open-in-find-window", "Open in Find Window")
                            .style(ButtonStyle::Outlined)
                            .key_binding(ui::KeyBinding::for_action_in(
                                &ToProjectSearch,
                                &focus_handle,
                                cx,
                            ))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ToProjectSearch), cx)
                            }),
                    ),
            )
    }
}
